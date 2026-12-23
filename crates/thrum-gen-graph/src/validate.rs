//! Structural validation (docs/performance-graph.md section 10 and
//! docs/motion-relationships.md section 9): everything that can be judged without a body.
//!
//! [`validate`] checks the graph alone. [`validate_with_templates`] also reads the motion
//! templates the nodes refer to (beats, parameters, looping, fixed beat durations); inline
//! templates are read by both. Checks that need a compiled template or a solved pose belong to
//! `thrum-gen-relate`: `graph.posture_unrealisable`, `graph.claim_coverage`,
//! `graph.hold_matches_posture`, `graph.exit_post`, a `finish` or `protect` region whose
//! duration is derived from a source, `skip_unsound`, and the `Authored` beat checks for
//! templates the store cannot supply.

use crate::condition::{ConditionField, GraphCondition};
use crate::model::{PerformanceGraph, StyleCondition};
use crate::node::{Claim, ClaimMode, Contract, EffectOn, ExitWhen, InterruptPolicy, InterruptTable, Node, NodeKind};
use crate::posture::Posture;
use crate::relationship::{Act, BridgePatch, Mechanism, PatchEdit, PhaseSpec, PivotTo, Relationship, Trigger};
use crate::selector::{Domain, DomainKind, Selector};
use crate::util::{glob, is_graph_slug};
use std::collections::{BTreeMap, BTreeSet};
use thrum_gen_core::Diagnostic;
use thrum_gen_motion::{style_key, template_beats, ExceptionKind, MotionTemplate, PerformanceRef, StyleKey, StyleRange, TemplateStore};

/// One result of validation: a code, a severity, the elements involved and a hint.
pub type Finding = Diagnostic;

/// Style keys the relationships add to the motion table (docs/motion-relationships.md section 6).
pub const REL_STYLE_KEYS: &[StyleKey] = &[
    StyleKey { key: "rel.side", neutral: 0.0, range: StyleRange::Signed },
    StyleKey { key: "rel.lead", neutral: 0.0, range: StyleRange::Signed },
    StyleKey { key: "rel.care", neutral: 0.5, range: StyleRange::Unit },
    StyleKey { key: "rel.collapse", neutral: 0.0, range: StyleRange::Unit },
];

/// The row of a style key of the graph: the motion table, or the relationship keys.
pub fn graph_style_key(key: &str) -> Option<StyleKey> {
    style_key(key).or_else(|| REL_STYLE_KEYS.iter().copied().find(|k| k.key == key))
}

/// Words that parse as selector atoms and so cannot be element ids.
const RESERVED: &[&str] = &["entry", "destination"];

/// Check the structure of a graph without a body or templates (inline templates are read).
pub fn validate(graph: &PerformanceGraph) -> Vec<Finding> {
    Check::new(graph, None).run()
}

/// [`validate`] with the templates the nodes refer to, for the checks that read them.
pub fn validate_with_templates(graph: &PerformanceGraph, templates: &TemplateStore) -> Vec<Finding> {
    Check::new(graph, Some(templates)).run()
}

struct Check<'a> {
    g: &'a PerformanceGraph,
    t: Option<&'a TemplateStore>,
    out: Vec<Finding>,
    rests: Vec<String>,
}

fn finite_band(b: [f32; 2]) -> bool {
    b[0].is_finite() && b[1].is_finite()
}

fn dom(kind: DomainKind) -> Domain {
    Domain::new(kind)
}

fn reldom(kind: DomainKind) -> Domain {
    Domain::in_relationship(kind)
}

impl<'a> Check<'a> {
    fn new(g: &'a PerformanceGraph, t: Option<&'a TemplateStore>) -> Check<'a> {
        Check { g, t, out: Vec::new(), rests: g.rest_ids() }
    }

    fn err(&mut self, code: &str, subject: &str, msg: impl Into<String>) {
        self.out.push(Diagnostic::error(code, msg).subject(subject));
    }

    fn err_hint(&mut self, code: &str, subject: &str, msg: impl Into<String>, hint: impl Into<String>) {
        self.out.push(Diagnostic::error(code, msg).subject(subject).hint(hint));
    }

    fn warn(&mut self, code: &str, subject: &str, msg: impl Into<String>) {
        self.out.push(Diagnostic::warning(code, msg).subject(subject));
    }

    /// `graph.selector` for each atom of `s` outside `domain`.
    fn sel(&mut self, s: &Selector, domain: Domain, subject: &str, field: &str) {
        for v in s.domain_violations(domain) {
            self.err("graph.selector", subject, format!("{field}: {v}"));
        }
    }

    fn postures_matching(&self, s: &Selector) -> usize {
        self.g.postures.iter().filter(|p| s.matches_named(&p.id, Some(&p.family))).count()
    }

    fn named_matching(&self, s: &Selector) -> usize {
        self.postures_matching(s) + self.g.performances.iter().filter(|n| s.matches_named(&n.id, Some(&n.family))).count()
    }

    fn template_of(&self, n: &'a Node) -> Option<&'a MotionTemplate> {
        match &n.performance {
            PerformanceRef::Inline { template } => Some(template),
            r @ PerformanceRef::File { .. } => self.t.and_then(|s| s.template_of(r)),
        }
    }

    fn run(mut self) -> Vec<Finding> {
        let g = self.g;
        self.ids();
        for p in &g.postures {
            self.posture(p);
        }
        self.rest_geometry();
        for n in &g.performances {
            self.node(n);
        }
        self.clocks();
        for r in &g.relationships {
            self.relationship(r);
        }
        self.ambiguity();
        self.compat();
        self.styles();
        self.defaults();
        self.unreachable();
        self.out
    }

    // ------------------------------------------------------------------ ids

    fn id_ok(&mut self, kind: &str, id: &str, seen: &mut BTreeSet<String>) {
        if !is_graph_slug(id) {
            self.err_hint("graph.id", id, format!("{kind} id `{id}` is malformed"), "ids are lowercase letters, digits, `_` and `-`");
        } else if RESERVED.contains(&id) {
            self.err("graph.id", id, format!("{kind} id `{id}` is a selector word"));
        }
        if !seen.insert(id.to_string()) {
            self.err("graph.id", id, format!("{kind} id `{id}` is used twice"));
        }
    }

    fn ids(&mut self) {
        let g = self.g;
        if !is_graph_slug(&g.id) {
            self.err("graph.id", &g.id, format!("graph id `{}` is malformed", g.id));
        }
        let mut seen = BTreeSet::new();
        for p in &g.postures {
            self.id_ok("posture", &p.id, &mut seen);
            let mut rests = BTreeSet::new();
            for r in &p.rests {
                self.id_ok("rest", &r.id, &mut rests);
            }
        }
        let mut seen = BTreeSet::new();
        for n in &g.performances {
            self.id_ok("node", &n.id, &mut seen);
        }
        let mut seen = BTreeSet::new();
        for r in &g.relationships {
            self.id_ok("relationship", &r.id, &mut seen);
        }
        for name in g.styles.keys() {
            if !is_graph_slug(name) {
                self.err("graph.id", name, format!("style sheet name `{name}` is malformed"));
            }
        }
    }

    // ------------------------------------------------------------------ postures

    fn band(&mut self, code: &str, subject: &str, what: &str, b: [f32; 2]) {
        if !finite_band(b) {
            self.err(code, subject, format!("{what} band {b:?} is not finite"));
        } else if b[0] > b[1] {
            self.err(code, subject, format!("{what} band {b:?} is inverted"));
        }
    }

    fn posture(&mut self, p: &Posture) {
        let id = p.id.as_str();
        for (i, b) in p.supports.iter().enumerate() {
            self.sel(&b.select, dom(DomainKind::Support), id, &format!("supports[{i}].select"));
            if b.count[0] > b.count[1] {
                self.err("graph.posture", id, format!("supports[{i}] count {:?} is inverted", b.count));
            }
        }
        for r in &p.rests {
            if !(r.radius_len.is_finite() && r.radius_len >= 0.0) {
                self.err("graph.posture", id, format!("rest `{}` has radius {}", r.id, r.radius_len));
            }
            if !(r.tolerance_len.is_finite() && r.tolerance_len >= 0.0) {
                self.err("graph.posture", id, format!("rest `{}` has tolerance {}", r.id, r.tolerance_len));
            }
            if r.offset_len.iter().any(|v| !v.is_finite()) {
                self.err("graph.posture", id, format!("rest `{}` has a non-finite offset", r.id));
            }
            if r.on.is_empty() || r.on == "bone:" {
                self.err("graph.posture", id, format!("rest `{}` names no landmark or bone", r.id));
            }
        }
        for (i, b) in p.reach.iter().enumerate() {
            self.sel(&b.select, dom(DomainKind::Support), id, &format!("reach[{i}].select"));
            self.band("graph.posture", id, &format!("reach[{i}] ratio"), b.ratio);
            if finite_band(b.ratio) && (b.ratio[0] < 0.0 || b.ratio[1] > 1.25) {
                self.err("graph.posture", id, format!("reach[{i}] ratio {:?} is outside 0..1.25", b.ratio));
            }
        }
        for (i, b) in p.placement.iter().enumerate() {
            self.sel(&b.select, dom(DomainKind::Support), id, &format!("placement[{i}].select"));
            self.band("graph.posture", id, &format!("placement[{i}] fore_aft_len"), b.fore_aft_len);
            self.band("graph.posture", id, &format!("placement[{i}] lateral_len"), b.lateral_len);
        }
        self.band("graph.posture", id, "body height", p.body.height);
        self.band("graph.posture", id, "body fore_aft_len", p.body.fore_aft_len);
        self.band("graph.posture", id, "body pitch_deg", p.body.pitch_deg);
        self.band("graph.posture", id, "body roll_deg", p.body.roll_deg);
        self.band("graph.posture", id, "motion speed", p.motion.speed);
        self.band("graph.posture", id, "motion yaw_rate_deg", p.motion.yaw_rate_deg);
        if p.stable && p.supports.is_empty() && p.rests.is_empty() {
            self.err_hint(
                "graph.posture",
                id,
                "a stable posture has no support band and no rest",
                "give it a support band or a rest, or set `stable` to false",
            );
        }
        for (k, v) in &p.pose {
            if !v.is_finite() {
                self.err("graph.posture", id, format!("pose channel `{k}` is not finite"));
            }
        }
        if p.family.is_empty() {
            self.err("graph.posture", id, "the posture has no family");
        }
    }

    fn rest_geometry(&mut self) {
        let mut first: BTreeMap<&str, (&str, &str, [f32; 3], f32)> = BTreeMap::new();
        for p in &self.g.postures {
            for r in &p.rests {
                match first.get(r.id.as_str()) {
                    None => {
                        first.insert(&r.id, (&p.id, &r.on, r.offset_len, r.radius_len));
                    }
                    Some((other, on, off, rad)) => {
                        if *on != r.on || *off != r.offset_len || *rad != r.radius_len {
                            let msg = format!("rest `{}` differs between postures `{other}` and `{}`: a rest id names one body region", r.id, p.id);
                            self.out.push(Diagnostic::error("graph.posture", msg).subject(r.id.as_str()).subject(p.id.as_str()).subject(*other));
                        }
                    }
                }
            }
        }
    }

    // ------------------------------------------------------------------ conditions

    fn cond(&mut self, c: &GraphCondition, subject: &str, field: &str, code: &str, in_rel: bool) {
        for (s, f) in c.selectors() {
            let kind = match f {
                ConditionField::Supports => DomainKind::Support,
                ConditionField::Contacts => DomainKind::Contact,
                ConditionField::Postures => DomainKind::Posture,
                ConditionField::PostureOrDestination => DomainKind::PostureOrDestination,
            };
            self.sel(s, Domain { kind, in_relationship: in_rel }, subject, field);
        }
        let band = |me: &mut Self, what: &str, b: [f32; 2]| {
            if !finite_band(b) || b[0] > b[1] {
                me.err(code, subject, format!("{field}: {what} band {b:?} is empty or inverted"));
            }
        };
        match c {
            GraphCondition::Moving { speed } => band(self, "speed", *speed),
            GraphCondition::Loaded { load, .. } => band(self, "load", *load),
            GraphCondition::Style { key, range } => {
                band(self, "style", *range);
                if graph_style_key(key).is_none() {
                    self.err("graph.style", subject, format!("{field}: unknown style key `{key}`"));
                }
            }
            GraphCondition::Body { height, pitch_deg, roll_deg } => {
                for (n, b) in [("height", height), ("pitch_deg", pitch_deg), ("roll_deg", roll_deg)] {
                    if let Some(b) = b {
                        band(self, n, *b);
                    }
                }
            }
            GraphCondition::Still { max_speed } | GraphCondition::Settled { max_speed } if !(max_speed.is_finite() && *max_speed >= 0.0) => {
                self.err(code, subject, format!("{field}: max_speed {max_speed} is not a speed"));
            }
            GraphCondition::Reach { within_len, .. } | GraphCondition::SupportAt { within_len, .. } if !(within_len.is_finite() && *within_len >= 0.0) => {
                self.err(code, subject, format!("{field}: within_len {within_len} is not a distance"));
            }
            GraphCondition::Not { condition } => self.cond(condition, subject, field, code, in_rel),
            _ => {}
        }
    }

    // ------------------------------------------------------------------ nodes

    fn node(&mut self, n: &'a Node) {
        let id = n.id.as_str();
        let tpl = self.template_of(n);
        if tpl.is_none() && (matches!(n.performance, PerformanceRef::Inline { .. }) || self.t.is_some()) {
            if let PerformanceRef::File { path, hash } = &n.performance {
                let why = match self.t.and_then(|t| t.get(path)) {
                    Some(_) => format!("the template at `{path}` does not hash to `{hash}`"),
                    None => format!("no template at `{path}`"),
                };
                self.err("graph.node", id, format!("node `{id}` refers to an unknown template: {why}"));
            }
        }
        if n.kind != NodeKind::Activity {
            if n.clock.is_some() {
                self.err("graph.node", id, format!("node `{id}` is not an activity and has a clock"));
            }
            if !n.posture_gain.is_empty() {
                self.err("graph.node", id, format!("node `{id}` is not an activity and has posture_gain"));
            }
        }
        for (k, v) in &n.posture_gain {
            if !(v.is_finite() && (0.0..=2.0).contains(v)) {
                self.err("graph.node", id, format!("posture_gain `{k}` = {v} is outside 0..2"));
            }
        }
        if let Some(s) = &n.schedule {
            if !finite_band(s.every_s) || s.every_s[0] <= 0.0 || s.every_s[0] > s.every_s[1] {
                self.err("graph.node", id, format!("schedule every_s {:?} is not a positive range", s.every_s));
            }
            if [s.weight, s.cooldown_s, s.mind_cooldown_s].iter().any(|v| !(v.is_finite() && *v >= 0.0)) {
                self.err("graph.node", id, "schedule weight and cooldowns must not be negative");
            }
            for c in &s.when {
                self.cond(c, id, "schedule.when", "graph.node", false);
            }
        }
        for s in &n.styles {
            if !self.g.styles.contains_key(s) {
                self.err_hint("graph.style", id, format!("node `{id}` names the unknown style sheet `{s}`"), known_list("style sheets", self.g.styles.keys()));
            }
        }
        self.contract(n, tpl);
    }

    fn contract(&mut self, n: &'a Node, tpl: Option<&'a MotionTemplate>) {
        let id = n.id.as_str();
        let c: &Contract = &n.contract;
        let beats: Option<Vec<String>> = tpl.map(template_beats);
        let beat_known = |b: &str| beats.as_ref().is_none_or(|v| v.iter().any(|x| x == b));
        let beat_list = beats.clone().unwrap_or_default();
        let missing_beat = |me: &mut Self, b: &str, what: &str| {
            if !beat_known(b) {
                me.err_hint("graph.contract", id, format!("{what} names the beat `{b}`, which the template lacks"), known_list("beats", beat_list.iter()));
            }
        };

        for (i, e) in c.entry.iter().enumerate() {
            let field = format!("entry[{i}]");
            self.sel(&e.posture, dom(DomainKind::Posture), id, &format!("{field}.posture"));
            if self.postures_matching(&e.posture) == 0 && e.posture.domain_violations(dom(DomainKind::Posture)).is_empty() {
                self.err_hint(
                    "graph.contract",
                    id,
                    format!("{field} selects no posture (`{}`)", e.posture),
                    known_list("postures", self.g.postures.iter().map(|p| &p.id)),
                );
            }
            for w in &e.when {
                self.cond(w, id, &format!("{field}.when"), "graph.contract", false);
            }
            if let Some(b) = &e.start_beat {
                missing_beat(self, b, &format!("{field}.start_beat"));
            }
            if let Some(t) = tpl {
                for k in e.bind.keys() {
                    if !t.params.contains_key(k) {
                        self.err_hint(
                            "graph.contract",
                            id,
                            format!("{field}.bind sets the parameter `{k}`, which the template does not declare"),
                            known_list("parameters", t.params.keys()),
                        );
                    }
                }
            }
        }
        if let Some(h) = &c.holds {
            self.sel(h, dom(DomainKind::Posture), id, "holds");
        }
        if n.kind.governs_body() {
            match &c.holds {
                None => self.err("graph.node", id, format!("{} `{id}` holds no posture: `holds` is not set", kind_name(n.kind))),
                Some(h) if self.postures_matching(h) == 0 => {
                    self.err_hint(
                        "graph.node",
                        id,
                        format!("{} `{id}` holds `{h}`, which matches no posture", kind_name(n.kind)),
                        known_list("postures", self.g.postures.iter().map(|p| &p.id)),
                    );
                }
                _ => {}
            }
            let postures: Vec<&Claim> = c.claims.iter().filter(|c| c.resource == Selector::Id("posture".into())).collect();
            if postures.len() > 1 || postures.iter().any(|c| c.mode != ClaimMode::Exclusive) {
                self.err_hint(
                    "graph.node",
                    id,
                    format!("{} `{id}` declares posture claims that are not a single exclusive claim", kind_name(n.kind)),
                    "the exclusive `posture` claim of a hold is derived from its posture; declare none, or one exclusive claim",
                );
            }
        }
        // Claims.
        for (i, cl) in c.claims.iter().enumerate() {
            let field = format!("claims[{i}]");
            self.sel(&cl.resource, dom(DomainKind::Resource), id, &format!("{field}.resource"));
            if cl.resource == Selector::Not(Box::new(Selector::Any)) {
                self.err("graph.contract", id, format!("{field} names no resource"));
            }
            if cl.min.is_some() && !cl.mode.is_support() {
                self.err("graph.contract", id, format!("{field} has `min` on a non-support claim"));
            }
            if !cl.parts.is_empty() && !cl.resource.atoms().iter().any(|(a, _)| matches!(a, Selector::Goal(_))) {
                self.err("graph.contract", id, format!("{field} has `parts` on a claim that is not a `goal:` resource"));
            }
            for b in &cl.beats {
                missing_beat(self, b, &format!("{field}.beats"));
            }
        }
        for i in 0..c.claims.len() {
            for j in i + 1..c.claims.len() {
                let (a, b) = (&c.claims[i], &c.claims[j]);
                let beats_meet = a.beats.is_empty() || b.beats.is_empty() || a.beats.iter().any(|x| b.beats.contains(x));
                let parts_meet = a.parts.is_empty() || b.parts.is_empty() || a.parts.iter().any(|x| b.parts.contains(x));
                if a.resource == b.resource && a.mode != b.mode && a.mode != ClaimMode::Shared && b.mode != ClaimMode::Shared && beats_meet && parts_meet {
                    self.err(
                        "graph.claim",
                        id,
                        format!("`{}` is claimed as {:?} and {:?} in overlapping beats (claims[{i}] and claims[{j}])", a.resource, a.mode, b.mode),
                    );
                }
            }
        }
        // Exits.
        for (i, e) in c.exit.iter().enumerate() {
            let field = format!("exit[{i}]");
            self.sel(&e.posture, dom(DomainKind::ExitPosture), id, &format!("{field}.posture"));
            let has_entry = e.posture.atoms().iter().any(|(a, _)| matches!(a, Selector::Entry));
            if !has_entry && self.postures_matching(&e.posture) == 0 && e.posture.domain_violations(dom(DomainKind::ExitPosture)).is_empty() {
                self.err_hint(
                    "graph.contract",
                    id,
                    format!("{field} selects no posture (`{}`)", e.posture),
                    known_list("postures", self.g.postures.iter().map(|p| &p.id)),
                );
            }
            if let ExitWhen::Beat { beat } = &e.when {
                missing_beat(self, beat, &format!("{field}.when"));
            }
            for w in &e.post {
                self.cond(w, id, &format!("{field}.post"), "graph.contract", false);
            }
        }
        // Interrupts.
        self.interrupt_table(&c.interrupts, id, "interrupts", true);
        if let Some(t) = tpl {
            for (key, _) in c.interrupts.at.iter() {
                missing_beat(self, key, "interrupts.at");
            }
            self.regions(n, t);
        }
        for b in &c.exit_beats {
            missing_beat(self, b, "exit_beats");
        }
        for b in &c.join_beats {
            missing_beat(self, b, "join_beats");
        }
        if let crate::node::Resume::Continue { max_age_s, posture } = &c.resume {
            self.sel(posture, dom(DomainKind::Posture), id, "resume.posture");
            if !(max_age_s.is_finite() && *max_age_s >= 0.0) {
                self.err("graph.contract", id, format!("resume max_age_s {max_age_s} is negative"));
            }
        }
        for (i, e) in c.effects.iter().enumerate() {
            if let EffectOn::Beat { beat } = &e.on {
                missing_beat(self, beat, &format!("effects[{i}].on"));
            }
            if !(finite_band(e.clamp) && e.clamp[0] <= e.clamp[1] && e.half_life_s.is_finite() && e.half_life_s >= 0.0 && e.value.is_finite()) {
                self.err("graph.contract", id, format!("effects[{i}] (`{}`) has an inverted clamp, a negative half life or a non-finite value", e.key));
            }
        }
        for (i, s) in c.sync.iter().enumerate() {
            let other = self.g.node(&s.with);
            if other.is_none() || s.with == n.id {
                self.err_hint(
                    "graph.contract",
                    id,
                    format!("sync[{i}] names `{}`, which is not another node", s.with),
                    known_list("nodes", self.g.performances.iter().map(|x| &x.id)),
                );
            }
            missing_beat(self, &s.beat, &format!("sync[{i}].beat"));
            if let Some(other_beats) = other.and_then(|o| self.template_of(o)).map(template_beats) {
                if !other_beats.contains(&s.to) {
                    self.err("graph.contract", id, format!("sync[{i}].to names the beat `{}`, which `{}` lacks", s.to, s.with));
                }
            }
            if !finite_band(s.tempo_window)
                || s.tempo_window[0] <= 0.0
                || s.tempo_window[0] > s.tempo_window[1]
                || !(s.wait_max_s.is_finite() && s.wait_max_s >= 0.0)
            {
                self.err("graph.contract", id, format!("sync[{i}] has an empty tempo window or a negative wait"));
            }
        }
    }

    fn interrupt_table(&mut self, table: &InterruptTable, subject: &str, field: &str, node: bool) {
        for (key, policy) in table.policies() {
            if let InterruptPolicy::Recover { relationship } = policy {
                let at = key.map_or(field.to_string(), |k| format!("{field}.at.{k}"));
                match self.g.relationship(relationship) {
                    None => {
                        let code = if node { "graph.contract" } else { "graph.relationship.recover" };
                        self.err_hint(
                            code,
                            subject,
                            format!("{at} recovers through the unknown relationship `{relationship}`"),
                            known_list("relationships", self.g.relationships.iter().map(|r| &r.id)),
                        );
                    }
                    Some(r) if !node && (r.id == subject) => {
                        self.err("graph.relationship.recover", subject, format!("{at} recovers through the relationship itself"));
                    }
                    Some(r) if !node && r.from != Selector::Any => {
                        self.err(
                            "graph.relationship.recover",
                            subject,
                            format!("{at} recovers through `{relationship}`, whose `from` is `{}`, not `*`", r.from),
                        );
                    }
                    _ => {}
                }
            }
        }
    }

    /// `finish` and `protect` regions longer than the defaults allow, for fixed beat durations.
    fn regions(&mut self, n: &Node, t: &MotionTemplate) {
        let id = n.id.as_str();
        let durations: BTreeMap<String, f32> = t
            .performance
            .pointer("/timing/beats")
            .and_then(|b| b.as_array())
            .map(|beats| {
                beats
                    .iter()
                    .filter_map(|b| {
                        let id = b.get("id")?.as_str()?.to_string();
                        let d = b.get("duration")?;
                        (d.get("kind")?.as_str()? == "fixed").then(|| d.get("seconds")?.as_f64().map(|s| (id, s as f32)))?
                    })
                    .collect()
            })
            .unwrap_or_default();
        let table = &n.contract.interrupts;
        for (beat, seconds) in &durations {
            let policy = table.at.get(beat).unwrap_or(&table.default);
            let (limit, name) = match policy {
                InterruptPolicy::Finish {} => (self.g.defaults.max_finish_s, "finish"),
                InterruptPolicy::Protect {} => (self.g.defaults.max_protect_s, "protect"),
                _ => continue,
            };
            if *seconds > limit {
                self.err_hint(
                    "graph.contract",
                    id,
                    format!("beat `{beat}` is {seconds} s long and is `{name}`, which may take at most {limit} s"),
                    "shorten the beat, use `free`, or raise the limit in `defaults`",
                );
            }
        }
    }

    fn clocks(&mut self) {
        let mut by_clock: BTreeMap<&str, Vec<&Node>> = BTreeMap::new();
        for n in &self.g.performances {
            if let Some(c) = &n.clock {
                by_clock.entry(c.as_str()).or_default().push(n);
            }
        }
        for (clock, nodes) in by_clock {
            if nodes.len() < 2 && nodes.iter().all(|n| n.kind == NodeKind::Activity) {
                continue;
            }
            for n in nodes {
                if n.kind != NodeKind::Activity {
                    self.err("graph.clock", &n.id, format!("`{}` shares the clock `{clock}` and is not an activity", n.id));
                    continue;
                }
                if let Some(t) = self.template_of(n) {
                    let looping = t.performance.pointer("/timing/looping").and_then(|v| v.as_bool()).unwrap_or(false);
                    if !looping {
                        self.err("graph.clock", &n.id, format!("`{}` shares the clock `{clock}` and its template does not loop", n.id));
                    }
                }
            }
        }
    }

    // ------------------------------------------------------------------ relationships

    fn relationship(&mut self, r: &'a Relationship) {
        let id = r.id.as_str();
        // Selectors.
        self.sel(&r.from, dom(DomainKind::Origin), id, "from");
        self.sel(&r.to, dom(DomainKind::Posture), id, "to");
        for (i, w) in r.when.iter().enumerate() {
            self.cond(w, id, &format!("when[{i}]"), "graph.relationship.range", true);
        }
        self.origin_atoms(r, &r.from);
        let from_ok = r.from.domain_violations(dom(DomainKind::Origin)).is_empty();
        let has_origin = r.from.atoms().iter().any(|(a, _)| matches!(a, Selector::Bridge(_) | Selector::Phase { .. }));
        if from_ok && !has_origin && r.from != Selector::Any && self.named_matching(&r.from) == 0 {
            self.err_hint(
                "graph.relationship.selector",
                id,
                format!("`from` (`{}`) selects no posture or node", r.from),
                known_list("postures and nodes", self.g.postures.iter().map(|p| &p.id).chain(self.g.performances.iter().map(|n| &n.id))),
            );
        }
        if r.to == Selector::Any {
            if self.g.defaults.recovery.as_deref() != Some(id) {
                self.err_hint(
                    "graph.relationship.selector",
                    id,
                    "`to` is `*`, which only the recovery relationship may use",
                    "name this relationship in `defaults.recovery`, or select postures",
                );
            }
        } else if r.to.domain_violations(dom(DomainKind::Posture)).is_empty() && self.named_matching(&r.to) == 0 {
            self.err_hint(
                "graph.relationship.selector",
                id,
                format!("`to` (`{}`) selects no posture or node", r.to),
                known_list("postures and nodes", self.g.postures.iter().map(|p| &p.id).chain(self.g.performances.iter().map(|n| &n.id))),
            );
        }
        self.interrupt_table(&r.interrupts, id, "interrupts", false);
        for k in r.interrupts.at.keys() {
            if !self.phase_ids(r).contains(k) {
                self.err_hint(
                    "graph.relationship.phases",
                    id,
                    format!("interrupts.at names the phase `{k}`, which the relationship lacks"),
                    known_list("phases", self.phase_ids(r).iter()),
                );
            }
        }
        // Timing.
        let d = r.timing.duration_s;
        if !finite_band(d) || d[0] <= 0.0 || d[1] <= 0.0 || d[0] > d[1] {
            self.err("graph.relationship.duration", id, format!("duration_s {d:?} is inverted or not positive"));
        }
        if let Some(s) = r.timing.settle_s {
            if !(s.is_finite() && s > 0.0) {
                self.err("graph.relationship.duration", id, format!("settle_s {s} is not positive"));
            }
        }
        // Constraints.
        for (i, s) in r.constraints.keep_planted.iter().enumerate() {
            self.sel(s, reldom(DomainKind::Support), id, &format!("constraints.keep_planted[{i}]"));
        }
        let c = &r.constraints;
        if !(c.balance_margin_len.is_finite() && c.body_clearance_len.is_finite() && c.max_slip.is_finite() && c.max_slip >= 0.0) {
            self.err("graph.relationship.range", id, "constraints hold a non-finite value or a negative max_slip");
        }
        for s in &r.destination.placement {
            self.sel(&s.select, dom(DomainKind::Support), id, "destination.placement");
        }
        for s in &r.destination.reach {
            self.sel(&s.select, dom(DomainKind::Support), id, "destination.reach");
        }
        // Mechanism.
        self.mechanism(r, &r.mechanism, 0);
        // Variants.
        let base = r.phases();
        for (name, v) in &r.variants {
            if !is_graph_slug(name) {
                self.err("graph.id", id, format!("variant name `{name}` of `{id}` is malformed"));
            }
            for (k, val) in &v.style {
                match graph_style_key(k) {
                    None => self.err_hint(
                        "graph.relationship.variant",
                        id,
                        format!("variant `{name}` sets the unknown style key `{k}`"),
                        "style keys are the table of docs/motion-ir.md section 8 and the `rel.*` keys",
                    ),
                    Some(row) if !row.range.contains(*val) => {
                        self.err("graph.relationship.variant", id, format!("variant `{name}` sets `{k}` = {val}, which is out of range"))
                    }
                    _ => {}
                }
            }
            match resolve_phase_ops(base, &v.phases) {
                Err(problems) => {
                    for p in problems {
                        self.err("graph.relationship.variant_op", id, format!("variant `{name}`: {p}"));
                    }
                }
                Ok(resolved) => {
                    if !v.phases.is_empty() {
                        self.phase_list(r, &resolved.phases, &format!("variant `{name}`"), true);
                    }
                }
            }
        }
        // Patches.
        let mut patch_ids = BTreeSet::new();
        let phases = self.phase_ids(r);
        for p in &r.patches {
            self.patch(r, p, &phases, &mut patch_ids);
        }
        // Exceptions.
        self.exceptions(r);
    }

    fn origin_atoms(&mut self, r: &Relationship, s: &Selector) {
        for (a, _) in s.atoms() {
            match a {
                Selector::Bridge(rel) if self.g.relationship(rel).is_none() => {
                    self.err_hint(
                        "graph.relationship.selector",
                        &r.id,
                        format!("origin `bridge:{rel}` names an unknown relationship"),
                        known_list("relationships", self.g.relationships.iter().map(|x| &x.id)),
                    );
                }
                Selector::Phase { relationship, phase } => match self.g.relationship(relationship) {
                    None => self.err_hint(
                        "graph.relationship.selector",
                        &r.id,
                        format!("origin `phase:{relationship}.{phase}` names an unknown relationship"),
                        known_list("relationships", self.g.relationships.iter().map(|x| &x.id)),
                    ),
                    Some(other) => {
                        let ids = self.phase_ids(other);
                        if !ids.contains(phase) {
                            self.err_hint(
                                "graph.relationship.selector",
                                &r.id,
                                format!("origin `phase:{relationship}.{phase}` names an unknown phase"),
                                known_list("phases", ids.iter()),
                            );
                        }
                    }
                },
                _ => {}
            }
        }
    }

    /// Phase ids of the base mechanism and of every phase a variant inserts.
    fn phase_ids(&self, r: &Relationship) -> BTreeSet<String> {
        let mut ids: BTreeSet<String> = r.phases().iter().map(|p| p.id.clone()).collect();
        if let Mechanism::Authored { phases, .. } = &r.mechanism {
            ids.extend(phases.iter().map(|b| b.phase.clone()));
        }
        for v in r.variants.values() {
            for op in &v.phases {
                if let crate::relationship::PhaseOp::Insert { spec, .. } = op {
                    ids.insert(spec.id.clone());
                }
            }
        }
        ids
    }

    fn mechanism(&mut self, r: &'a Relationship, m: &'a Mechanism, depth: usize) {
        let id = r.id.as_str();
        match m {
            Mechanism::Compose {} => {}
            Mechanism::Continuous { max_body_len, max_pose } => {
                if !(max_body_len.is_finite() && *max_body_len > 0.0 && max_pose.is_finite() && *max_pose > 0.0) {
                    self.err("graph.relationship.continuous", id, "max_body_len and max_pose must be positive");
                }
            }
            Mechanism::Choreography { phases } => {
                if phases.is_empty() {
                    self.err("graph.relationship.phases", id, "a choreography has no phases");
                }
                self.phase_list(r, phases, "mechanism", false);
            }
            Mechanism::Authored { performance, gate, phases, fallback } => {
                self.sel(&gate.posture, dom(DomainKind::Posture), id, "gate.posture");
                if self.postures_matching(&gate.posture) == 0 && gate.posture.domain_violations(dom(DomainKind::Posture)).is_empty() {
                    self.err("graph.relationship.authored", id, format!("the gate selects no posture (`{}`)", gate.posture));
                }
                if !(gate.max_pose.is_finite() && gate.max_pose > 0.0 && gate.max_body_len.is_finite() && gate.max_body_len > 0.0) {
                    self.err("graph.relationship.authored", id, "the gate bounds max_pose and max_body_len must be positive");
                }
                if phases.is_empty() {
                    self.err("graph.relationship.authored", id, "the beat-to-phase map is empty");
                }
                let beats: Option<Vec<String>> = match performance {
                    PerformanceRef::Inline { template } => Some(template_beats(template)),
                    f @ PerformanceRef::File { .. } => self.t.and_then(|s| s.template_of(f)).map(template_beats),
                };
                let mut seen = BTreeSet::new();
                for bp in phases {
                    if let Some(b) = &beats {
                        if !b.contains(&bp.beat) {
                            self.err_hint("graph.relationship.authored", id, format!("the clip lacks the beat `{}`", bp.beat), known_list("beats", b.iter()));
                        }
                    }
                    if !seen.insert(bp.phase.as_str()) || !is_graph_slug(&bp.phase) {
                        self.err("graph.relationship.authored", id, format!("phase `{}` of the beat map is malformed or repeated", bp.phase));
                    }
                }
                match fallback {
                    Some(f) if depth < 4 => self.mechanism(r, f, depth + 1),
                    Some(_) => self.err("graph.relationship.authored", id, "fallbacks are nested too deeply"),
                    None => {}
                }
            }
        }
    }

    fn phase_list(&mut self, r: &Relationship, phases: &[PhaseSpec], label: &str, resulting: bool) {
        let id = r.id.as_str();
        let at = |s: String| if resulting { format!("{label}: {s}") } else { s };
        let mut seen: BTreeMap<&str, usize> = BTreeMap::new();
        let mut emitted: Vec<String> = Vec::new();
        for (i, p) in phases.iter().enumerate() {
            if !is_graph_slug(&p.id) {
                self.err("graph.id", id, at(format!("phase id `{}` is malformed", p.id)));
            }
            if seen.insert(p.id.as_str(), i).is_some() {
                self.err("graph.relationship.phases", id, at(format!("two phases share the id `{}`", p.id)));
            }
            if !(p.share.is_finite() && p.share > 0.0) {
                self.err("graph.relationship.phases", id, at(format!("phase `{}` has share {}, which is not positive", p.id, p.share)));
            }
            for g in &p.gate {
                if !g.is_style_only() {
                    self.err(
                        "graph.relationship.phases",
                        id,
                        at(format!("phase `{}` gate holds a `{}` condition; gates take `style` and `not` only", p.id, g.kind())),
                    );
                }
                self.cond(g, id, &format!("phase `{}` gate", p.id), "graph.relationship.range", true);
            }
            for g in &p.skip_if {
                self.cond(g, id, &format!("phase `{}` skip_if", p.id), "graph.relationship.range", true);
            }
            for g in &p.guarantees {
                self.cond(g, id, &format!("phase `{}` guarantees", p.id), "graph.relationship.range", true);
            }
            self.trigger(id, &p.id, &p.start, &seen, i, &emitted, false, resulting.then_some(label));
            self.act(r, p);
            if let Act::Feet { steps } = &p.act {
                for (k, s) in steps.iter().enumerate() {
                    self.trigger(id, &format!("{}.steps[{k}]", p.id), &s.start, &seen, i, &emitted, true, resulting.then_some(label));
                }
            }
            emitted.extend(events_of(&p.act));
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn trigger(
        &mut self,
        rel: &str,
        phase: &str,
        t: &Trigger,
        seen: &BTreeMap<&str, usize>,
        index: usize,
        emitted: &[String],
        in_step: bool,
        label: Option<&str>,
    ) {
        let at = |s: String| match label {
            Some(l) => format!("{l}: {s}"),
            None => s,
        };
        let code = "graph.relationship.trigger";
        let finite = |v: f32| v.is_finite();
        let earlier = |me: &mut Self, name: &str| match seen.get(name) {
            None => me.err(code, rel, at(format!("`{phase}` starts from the unknown phase `{name}`"))),
            Some(&j) if j >= index => me.err(code, rel, at(format!("`{phase}` starts from `{name}`, which is not earlier in the list"))),
            _ => {}
        };
        match t {
            Trigger::Start { delay_s } => {
                if !finite(*delay_s) {
                    self.err(code, rel, at(format!("`{phase}` has a non-finite delay")));
                }
            }
            Trigger::With { phase: p, offset_s } => {
                if in_step {
                    self.err(code, rel, at(format!("`{phase}`: a foot step starts at the phase start or after an event, not `with` a phase")));
                } else {
                    earlier(self, p);
                }
                if !finite(*offset_s) {
                    self.err(code, rel, at(format!("`{phase}` has a non-finite offset")));
                }
            }
            Trigger::After { phase: p, at: frac, offset_s } => {
                if in_step {
                    self.err(code, rel, at(format!("`{phase}`: a foot step starts at the phase start or after an event, not `after` a phase")));
                } else {
                    earlier(self, p);
                }
                if !(finite(*frac) && (0.0..=1.0).contains(frac) && finite(*offset_s)) {
                    self.err(code, rel, at(format!("`{phase}` starts at {frac} of `{p}` offset {offset_s}: `at` is 0..1 and the offset must be finite")));
                }
            }
            Trigger::Event { event, offset_s } => {
                let own = in_step && (event.starts_with("land:") || event.starts_with("lift:"));
                if !own && !emitted.iter().any(|pat| glob(pat, event) || glob(event, pat)) {
                    self.err_hint(
                        code,
                        rel,
                        at(format!("`{phase}` starts at the event `{event}`, which no earlier phase emits")),
                        "events: `contact:<rest>`, `clear:<rest>`, `lift:<support>`, `land:<support>`, `stopped`, `aligned`",
                    );
                }
                if !finite(*offset_s) {
                    self.err(code, rel, at(format!("`{phase}` has a non-finite offset")));
                }
            }
        }
    }

    fn act(&mut self, r: &Relationship, p: &PhaseSpec) {
        let id = r.id.as_str();
        let rs = "graph.relationship.act_resource";
        let range = "graph.relationship.range";
        let ph = p.id.as_str();
        let unit = |v: f32| v.is_finite() && (0.0..=1.0).contains(&v);
        let nonneg = |v: f32| v.is_finite() && v >= 0.0;
        match &p.act {
            Act::Anticipate { amount } => {
                if !nonneg(*amount) {
                    self.err(range, id, format!("phase `{ph}`: anticipate amount {amount} is negative"));
                }
            }
            Act::ShiftWeight { off, onto, amount } => {
                self.sel(off, reldom(DomainKind::Contact), id, &format!("phase `{ph}` off"));
                self.sel(onto, reldom(DomainKind::Contact), id, &format!("phase `{ph}` onto"));
                if !unit(*amount) {
                    self.err(range, id, format!("phase `{ph}`: shift_weight amount {amount} is outside 0..1"));
                }
            }
            Act::Release { supports } => self.sel(supports, reldom(DomainKind::Support), id, &format!("phase `{ph}` supports")),
            Act::Feet { steps } => {
                if steps.is_empty() {
                    self.err(rs, id, format!("phase `{ph}`: a feet act has no steps"));
                }
                for (k, s) in steps.iter().enumerate() {
                    self.sel(&s.select, reldom(DomainKind::Support), id, &format!("phase `{ph}` steps[{k}].select"));
                    if !(unit(s.drag) && nonneg(s.lift) && nonneg(s.stagger_s) && nonneg(s.tolerance_len)) {
                        self.err(range, id, format!("phase `{ph}`: steps[{k}] has a drag outside 0..1 or a negative lift, stagger or tolerance"));
                    }
                }
            }
            Act::Rock { cycles, amplitude, advance_len } => {
                if *cycles == 0 || !nonneg(*amplitude) || !advance_len.is_finite() {
                    self.err(range, id, format!("phase `{ph}`: rock needs at least one cycle and a non-negative amplitude"));
                }
            }
            Act::Slide { select, drag, .. } => {
                self.sel(select, reldom(DomainKind::Contact), id, &format!("phase `{ph}` select"));
                if !unit(*drag) {
                    self.err(range, id, format!("phase `{ph}`: slide drag {drag} is outside 0..1"));
                }
            }
            Act::Pivot { about, yaw, .. } => {
                if about.is_empty() {
                    self.err(rs, id, format!("phase `{ph}`: a pivot names no rest"));
                }
                self.rest_names(id, ph, about);
                if about.len() == 2 && !matches!(yaw, PivotTo::Keep {}) {
                    self.err(rs, id, format!("phase `{ph}`: a pivot about two rests turns about the line through them and cannot also yaw"));
                }
            }
            Act::MoveBody { via, .. } => {
                for v in via {
                    if !unit(v.at) {
                        self.err(range, id, format!("phase `{ph}`: a via at {} is outside 0..1", v.at));
                    }
                }
            }
            Act::Rest { rests } | Act::Unrest { rests } => self.rest_names(id, ph, rests),
            Act::Fold { select, ratio } | Act::Unfold { select, ratio } => {
                self.sel(select, reldom(DomainKind::Support), id, &format!("phase `{ph}` select"));
                if let Some(v) = ratio {
                    if !unit(*v) {
                        self.err(rs, id, format!("phase `{ph}`: the reach ratio {v} is outside 0..1"));
                    }
                }
            }
            Act::Shape { chains } => {
                if chains.is_empty() {
                    self.err(rs, id, format!("phase `{ph}`: a shape act names no chain"));
                }
                for (k, c) in chains.iter().enumerate() {
                    self.sel(&c.select, reldom(DomainKind::Control), id, &format!("phase `{ph}` chains[{k}].select"));
                    if !(unit(c.delay) && unit(c.settle) && nonneg(c.overshoot)) {
                        self.err(range, id, format!("phase `{ph}`: chains[{k}] has a delay or settle outside 0..1 or a negative overshoot"));
                    }
                }
            }
            Act::Settle { targets, amount, time_s } => {
                for t in targets {
                    self.sel(t, reldom(DomainKind::Control), id, &format!("phase `{ph}` targets"));
                }
                if !(nonneg(*amount) && time_s.is_finite() && *time_s > 0.0) {
                    self.err(range, id, format!("phase `{ph}`: settle needs a non-negative amount and a positive time"));
                }
            }
            Act::Hold { seconds } => {
                if !(seconds.is_finite() && *seconds > 0.0) {
                    self.err(range, id, format!("phase `{ph}`: hold seconds {seconds} is not positive"));
                }
            }
            Act::Follow { frequency_hz, damping, gain, drag, .. } => {
                if [frequency_hz, damping, gain, drag].iter().any(|v| v.is_some_and(|x| !nonneg(x))) {
                    self.err(range, id, format!("phase `{ph}`: follow parameters must not be negative"));
                }
            }
            Act::Reach { hold_s, .. } => {
                if !nonneg(*hold_s) {
                    self.err(range, id, format!("phase `{ph}`: reach hold_s {hold_s} is negative"));
                }
            }
            Act::Stop { .. } | Act::Turn { .. } | Act::Perform { .. } => {}
        }
    }

    fn rest_names(&mut self, rel: &str, phase: &str, names: &[String]) {
        for n in names {
            if !self.rests.contains(n) {
                let hint = known_list("rests", self.rests.iter());
                self.err_hint("graph.relationship.act_resource", rel, format!("phase `{phase}` names the rest `{n}`, which no posture defines"), hint);
            }
        }
    }

    fn patch(&mut self, r: &Relationship, p: &BridgePatch, phases: &BTreeSet<String>, seen: &mut BTreeSet<String>) {
        let id = r.id.as_str();
        if !is_graph_slug(&p.id) || !seen.insert(p.id.clone()) {
            self.err("graph.id", id, format!("patch id `{}` is malformed or used twice", p.id));
        }
        if !phases.contains(&p.phase) {
            self.err_hint(
                "graph.relationship.patch",
                id,
                format!("patch `{}` names the phase `{}`, which the relationship lacks", p.id, p.phase),
                known_list("phases", phases.iter()),
            );
        }
        let unit = |v: f32| v.is_finite() && (0.0..=1.0).contains(&v);
        for e in &p.edits {
            match e {
                PatchEdit::Key { at, value, channel, .. } => {
                    if !unit(*at) || !value.is_finite() || channel.is_empty() {
                        self.err("graph.relationship.patch", id, format!("patch `{}` has a key at {at} (0..1 of the phase) with value {value}", p.id));
                    }
                }
                PatchEdit::Move { key, at } => {
                    if !unit(*at) {
                        self.err("graph.relationship.patch", id, format!("patch `{}` moves `{key}` to {at}, outside 0..1", p.id));
                    }
                    self.patch_key(id, p, key);
                }
                PatchEdit::Drop { key } => self.patch_key(id, p, key),
            }
        }
    }

    fn patch_key(&mut self, rel: &str, p: &BridgePatch, key: &str) {
        let ok = key.split_once('.').is_some_and(|(phase, rest)| phase == p.phase && !rest.is_empty());
        if !ok {
            self.err_hint(
                "graph.relationship.patch",
                rel,
                format!("patch `{}` names the generated key `{key}`, which does not belong to the phase `{}`", p.id, p.phase),
                "generated keys are named `<phase>.<channel>.<n>`",
            );
        }
    }

    fn exceptions(&mut self, r: &Relationship) {
        let id = r.id.as_str();
        let allow = |k: ExceptionKind| r.constraints.allow.contains(&k);
        let check = |me: &mut Self, phases: &[PhaseSpec]| {
            for p in phases {
                let slides = match &p.act {
                    Act::Slide { .. } => true,
                    Act::Feet { steps } => steps.iter().any(|s| s.drag > 0.5),
                    _ => false,
                };
                if slides && !allow(ExceptionKind::Slide) {
                    me.err_hint(
                        "graph.relationship.exception",
                        id,
                        format!("phase `{}` slides a contact and `constraints.allow` lacks `slide`", p.id),
                        "add `slide` to constraints.allow",
                    );
                }
            }
        };
        check(self, r.phases());
        for v in r.variants.values() {
            for op in &v.phases {
                match op {
                    crate::relationship::PhaseOp::Insert { spec, .. } | crate::relationship::PhaseOp::Replace { spec, .. } => {
                        check(self, std::slice::from_ref(spec))
                    }
                    _ => {}
                }
            }
        }
        let collapse = |m: &BTreeMap<String, f32>| m.get("rel.collapse").is_some_and(|v| *v > 0.0);
        let reached = collapse(&self.g.defaults.style) || r.variants.values().any(|v| collapse(&v.style));
        if reached && !allow(ExceptionKind::Imbalance) {
            self.warn(
                "graph.relationship.exception",
                id,
                "a style value sets `rel.collapse`, which declares an `imbalance` exception, and `constraints.allow` lacks `imbalance`; it has no effect",
            );
        }
    }

    /// Two relationships that match the same pairs with the same specificity and priority.
    fn ambiguity(&mut self) {
        let g = self.g;
        let rules: Vec<&Relationship> = g.relationships.iter().filter(|r| g.defaults.recovery.as_deref() != Some(r.id.as_str())).collect();
        for i in 0..rules.len() {
            for j in i + 1..rules.len() {
                let (a, b) = (rules[i], rules[j]);
                if a.priority != b.priority || crate::lookup::specificity(a) != crate::lookup::specificity(b) {
                    continue;
                }
                let names: Vec<(&str, &str)> = g
                    .postures
                    .iter()
                    .map(|p| (p.id.as_str(), p.family.as_str()))
                    .chain(g.performances.iter().map(|n| (n.id.as_str(), n.family.as_str())))
                    .collect();
                let meets = |x: &Selector, y: &Selector| names.iter().any(|(id, fam)| x.matches_named(id, Some(fam)) && y.matches_named(id, Some(fam)));
                let same_origin = a.from == b.from || (meets(&a.from, &b.from));
                if same_origin && meets(&a.to, &b.to) && a.when == b.when {
                    self.out.push(
                        Diagnostic::warning(
                            "graph.relationship.ambiguous",
                            format!("`{}` and `{}` match the same pairs with the same specificity and priority", a.id, b.id),
                        )
                        .subject(a.id.as_str())
                        .subject(b.id.as_str())
                        .hint("give one a higher priority, or narrow one of the selectors"),
                    );
                }
            }
        }
    }

    // ------------------------------------------------------------------ the rest

    fn compat(&mut self) {
        for (i, r) in self.g.compatibility.iter().enumerate() {
            let subject = format!("compatibility[{i}]");
            self.sel(&r.a, dom(DomainKind::Node), &subject, "a");
            self.sel(&r.b, dom(DomainKind::Node), &subject, "b");
            for (field, s) in [("a", &r.a), ("b", &r.b)] {
                let n = self.g.performances.iter().filter(|n| s.matches_named(&n.id, Some(&n.family))).count();
                if n == 0 && s.domain_violations(dom(DomainKind::Node)).is_empty() {
                    self.err_hint(
                        "graph.compat",
                        &subject,
                        format!("`{field}` (`{s}`) selects no performance"),
                        known_list("nodes", self.g.performances.iter().map(|n| &n.id)),
                    );
                }
            }
        }
    }

    fn styles(&mut self) {
        for (name, sheet) in &self.g.styles {
            self.style_values("graph.style", name, "values", &sheet.values);
            if sheet.when.is_empty() {
                self.err("graph.style", name, format!("style sheet `{name}` has no condition"));
            }
            for c in &sheet.when {
                let bad = match c {
                    StyleCondition::Emotion { min, .. } | StyleCondition::Manner { min, .. } | StyleCondition::Effect { min, .. } => !min.is_finite(),
                    StyleCondition::Axis { range, .. } => !finite_band(*range) || range[0] > range[1],
                    StyleCondition::Always {} => false,
                };
                if bad {
                    self.err("graph.style", name, format!("style sheet `{name}` has a condition with a non-finite threshold or an inverted range"));
                }
            }
        }
        let d = self.g.defaults.style.clone();
        self.style_values("graph.style", "defaults", "style", &d);
    }

    fn style_values(&mut self, code: &str, subject: &str, field: &str, values: &BTreeMap<String, f32>) {
        for (k, v) in values {
            match graph_style_key(k) {
                None => self.err_hint(
                    code,
                    subject,
                    format!("{field}: unknown style key `{k}`"),
                    "style keys are the table of docs/motion-ir.md section 8 and the `rel.*` keys",
                ),
                Some(row) if !row.range.contains(*v) => self.err(code, subject, format!("{field}: `{k}` = {v} is out of range")),
                _ => {}
            }
        }
    }

    fn defaults(&mut self) {
        let d = &self.g.defaults;
        let positive = [
            ("inertial_settle_s", d.inertial_settle_s),
            ("max_finish_s", d.max_finish_s),
            ("max_protect_s", d.max_protect_s),
            ("reversal_dwell_s", d.reversal_dwell_s),
            ("free_lift_len", d.free_lift_len),
        ];
        for (name, v) in positive {
            if !(v.is_finite() && v > 0.0) {
                self.err("graph.defaults", "defaults", format!("{name} = {v} is not positive"));
            }
        }
        if d.max_candidates == 0 {
            self.err("graph.defaults", "defaults", "max_candidates is 0");
        }
        if !(d.fold_ratio.is_finite() && (0.0..=1.0).contains(&d.fold_ratio)) {
            self.err("graph.defaults", "defaults", format!("fold_ratio {} is outside 0..1", d.fold_ratio));
        }
        if let Some(rec) = &d.recovery {
            match self.g.relationship(rec) {
                None => self.err_hint(
                    "graph.defaults",
                    "defaults",
                    format!("recovery names the unknown relationship `{rec}`"),
                    known_list("relationships", self.g.relationships.iter().map(|r| &r.id)),
                ),
                Some(r) if r.from != Selector::Any => {
                    self.err("graph.defaults", "defaults", format!("recovery names `{rec}`, whose `from` is `{}`, not `*`", r.from));
                }
                _ => {}
            }
        }
    }

    /// Warning: a hold none of whose entries any other hold can reach through a relationship
    /// or a non-interrupted exit.
    fn unreachable(&mut self) {
        let g = self.g;
        let holds: Vec<&Node> = g.performances.iter().filter(|n| n.kind == NodeKind::Hold).collect();
        if holds.len() < 2 {
            return;
        }
        let postures_of =
            |sel: &Selector| -> BTreeSet<&str> { g.postures.iter().filter(|p| sel.matches_named(&p.id, Some(&p.family))).map(|p| p.id.as_str()).collect() };
        // Edges between postures from relationships and from non-interrupted exits.
        let mut edges: Vec<(BTreeSet<&str>, BTreeSet<&str>)> = Vec::new();
        for r in &g.relationships {
            edges.push((postures_of(&r.from), postures_of(&r.to)));
        }
        for n in &g.performances {
            let entries: BTreeSet<&str> = if n.contract.entry.is_empty() {
                g.postures.iter().map(|p| p.id.as_str()).collect()
            } else {
                n.contract.entry.iter().flat_map(|e| postures_of(&e.posture)).collect()
            };
            for e in &n.contract.exit {
                if matches!(e.when, ExitWhen::Interrupted {}) {
                    continue;
                }
                if e.posture.atoms().iter().any(|(a, _)| matches!(a, Selector::Entry)) {
                    continue;
                }
                edges.push((entries.clone(), postures_of(&e.posture)));
            }
        }
        for h in &holds {
            let entries: BTreeSet<&str> = if h.contract.entry.is_empty() {
                continue;
            } else {
                h.contract.entry.iter().flat_map(|e| postures_of(&e.posture)).collect()
            };
            let mut reach: BTreeSet<&str> = holds.iter().filter(|o| o.id != h.id).flat_map(|o| o.contract.holds.iter().flat_map(&postures_of)).collect();
            let mut changed = true;
            while changed {
                changed = false;
                for (from, to) in &edges {
                    if from.iter().any(|p| reach.contains(p)) {
                        for t in to {
                            changed |= reach.insert(t);
                        }
                    }
                }
            }
            if !entries.iter().any(|p| reach.contains(p)) {
                self.out.push(
                    Diagnostic::warning("graph.unreachable", format!("no relationship or rule leads from another hold to an entry of `{}`", h.id))
                        .subject(h.id.as_str())
                        .hint("add a relationship whose `to` selects an entry posture of the hold"),
                );
            }
        }
    }
}

fn kind_name(k: NodeKind) -> &'static str {
    match k {
        NodeKind::Hold => "hold",
        NodeKind::Activity => "activity",
        NodeKind::Action => "action",
        NodeKind::Reaction => "reaction",
        NodeKind::Travel => "travel",
    }
}

fn known_list<I, S>(what: &str, ids: I) -> String
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let v: Vec<String> = ids.into_iter().map(|s| s.as_ref().to_string()).take(12).collect();
    if v.is_empty() {
        format!("the graph has no {what}")
    } else {
        format!("valid {what}: {}", v.join(", "))
    }
}

/// The event names (with `*` for what only a body can fill in) a phase act emits.
fn events_of(act: &Act) -> Vec<String> {
    let per = |prefix: &str, names: &[String]| -> Vec<String> {
        if names.is_empty() {
            vec![format!("{prefix}:*")]
        } else {
            names.iter().map(|n| format!("{prefix}:{n}")).collect()
        }
    };
    match act {
        Act::Rest { rests } => per("contact", rests),
        Act::Unrest { rests } => per("clear", rests),
        Act::Feet { steps } => steps
            .iter()
            .flat_map(|s| match s.select.is_plain_id() {
                Some(id) => vec![format!("lift:{id}"), format!("land:{id}")],
                None => vec!["lift:*".to_string(), "land:*".to_string()],
            })
            .collect(),
        Act::Stop { .. } => vec!["stopped".to_string()],
        Act::Turn { .. } => vec!["aligned".to_string()],
        _ => Vec::new(),
    }
}

/// The phase list a variant produces, and the phases it skips.
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedPhases {
    pub phases: Vec<PhaseSpec>,
    pub skipped: BTreeSet<String>,
}

/// Apply `ops` in order to `base`. `Skip` keeps the phase in the list and marks it skipped (its
/// trigger is resolved through it); `Insert` places a new phase after the named one (first when
/// `None`); `Replace` swaps a phase for a spec of the same id; `Edit` changes the given fields.
/// Every problem found is returned as text.
pub fn resolve_phase_ops(base: &[PhaseSpec], ops: &[crate::relationship::PhaseOp]) -> Result<ResolvedPhases, Vec<String>> {
    use crate::relationship::PhaseOp;
    let mut phases = base.to_vec();
    let mut skipped = BTreeSet::new();
    let mut problems = Vec::new();
    let pos = |phases: &[PhaseSpec], id: &str| phases.iter().position(|p| p.id == id);
    for (i, op) in ops.iter().enumerate() {
        match op {
            PhaseOp::Skip { phase } => {
                if pos(&phases, phase).is_none() {
                    problems.push(format!("ops[{i}] skips the phase `{phase}`, which does not exist"));
                } else {
                    skipped.insert(phase.clone());
                }
            }
            PhaseOp::Insert { after, spec } => {
                if pos(&phases, &spec.id).is_some() {
                    problems.push(format!("ops[{i}] inserts the phase `{}`, which already exists", spec.id));
                    continue;
                }
                match after {
                    None => phases.insert(0, spec.clone()),
                    Some(a) => match pos(&phases, a) {
                        Some(k) => phases.insert(k + 1, spec.clone()),
                        None => problems.push(format!("ops[{i}] inserts after the phase `{a}`, which does not exist")),
                    },
                }
            }
            PhaseOp::Replace { phase, spec } => {
                if spec.id != *phase {
                    problems.push(format!("ops[{i}] replaces `{phase}` with a spec of the id `{}`", spec.id));
                } else {
                    match pos(&phases, phase) {
                        Some(k) => phases[k] = spec.clone(),
                        None => problems.push(format!("ops[{i}] replaces the phase `{phase}`, which does not exist")),
                    }
                }
            }
            PhaseOp::Edit { phase, set } => match pos(&phases, phase) {
                None => problems.push(format!("ops[{i}] edits the phase `{phase}`, which does not exist")),
                Some(k) => {
                    let p = &mut phases[k];
                    if let Some(v) = set.share {
                        p.share = v;
                    }
                    if let Some(v) = &set.ease {
                        p.ease = v.clone();
                    }
                    if let Some(v) = &set.start {
                        p.start = v.clone();
                    }
                    if let Some(v) = &set.gate {
                        p.gate = v.clone();
                    }
                    if let Some(v) = &set.skip_if {
                        p.skip_if = v.clone();
                    }
                    if let Some(v) = &set.guarantees {
                        p.guarantees = v.clone();
                    }
                    if let Some(a) = set.amount {
                        let done = match &mut p.act {
                            Act::Anticipate { amount } | Act::ShiftWeight { amount, .. } | Act::Settle { amount, .. } => {
                                *amount = a;
                                true
                            }
                            Act::Rock { amplitude, .. } => {
                                *amplitude = a;
                                true
                            }
                            Act::Hold { seconds } => {
                                *seconds = a;
                                true
                            }
                            _ => false,
                        };
                        if !done {
                            problems.push(format!("ops[{i}] sets `amount` on the `{}` act of `{phase}`, which has none", p.act.kind()));
                        }
                    }
                }
            },
        }
    }
    if problems.is_empty() {
        Ok(ResolvedPhases { phases, skipped })
    } else {
        Err(problems)
    }
}
