//! Static grammar rules over a species body plan and the topology recorded in
//! the development state.

use crate::spec::{anchors_of, params_of, parent_kinds};
use thrum_gen_core::species::{Symmetry, TransitionKind};
use thrum_gen_core::{DevelopmentState, Diagnostic, SpeciesDefinition, StructureKind};

/// How a structure attaches to its parent's anchors.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum AnchorUse {
    /// One node attached to this anchor.
    Single(String),
    /// A left node on the first anchor and a mirrored right node on the second.
    Pair(String, String),
}

/// Resolve the anchor a structure names on a parent of `parent_kind`.
pub(crate) fn anchor_use(parent_kind: StructureKind, symmetry: Symmetry, anchor: &str) -> Option<AnchorUse> {
    let list = anchors_of(parent_kind);
    match symmetry {
        Symmetry::Pair => list.iter().find(|(name, _)| *name == anchor).map(|(name, paired)| {
            if *paired {
                AnchorUse::Pair(format!("{name}.left"), format!("{name}.right"))
            } else {
                AnchorUse::Pair(name.to_string(), name.to_string())
            }
        }),
        Symmetry::None => list.iter().find_map(|(name, paired)| {
            let matches = if *paired { anchor.strip_prefix(name).is_some_and(|rest| rest == ".left" || rest == ".right") } else { *name == anchor };
            matches.then(|| AnchorUse::Single(anchor.to_string()))
        }),
    }
}

fn has_transition(species: &SpeciesDefinition, kind: TransitionKind, structure: &str) -> bool {
    species.topology_transitions.iter().any(|t| t.kind == kind && t.structure == structure)
}

/// Node ids a structure expands to.
pub(crate) fn node_ids(id: &str, symmetry: Symmetry) -> Vec<String> {
    match symmetry {
        Symmetry::None => vec![id.to_string()],
        Symmetry::Pair => vec![format!("{id}.left"), format!("{id}.right")],
    }
}

fn err(code: &str, msg: String, subjects: &[&str]) -> Diagnostic {
    let mut d = Diagnostic::error(code, msg);
    for s in subjects {
        d = d.subject(*s);
    }
    d
}

/// Every grammar rule of docs/geometry.md, plus legality of the removals and
/// truncations recorded in `state`.
pub(crate) fn check_species(species: &SpeciesDefinition, state: &DevelopmentState) -> Vec<Diagnostic> {
    let structures = &species.body_plan.structures;
    let mut diags = Vec::new();

    for (i, s) in structures.iter().enumerate() {
        if structures[..i].iter().any(|o| o.id == s.id) {
            diags.push(err("anatomy.grammar.duplicate", format!("structure id `{}` is declared more than once", s.id), &[&s.id]));
        }
    }

    // Root.
    let roots: Vec<&_> = structures.iter().filter(|s| s.parent.is_none() && s.kind != StructureKind::Digit).collect();
    if roots.is_empty() {
        diags.push(Diagnostic::error("anatomy.grammar.root", "the body plan has no root structure").hint("declare a `torso` structure without a parent"));
    }
    for (k, r) in roots.iter().enumerate() {
        if k > 0 {
            diags.push(err("anatomy.grammar.root", format!("`{}` is a second root; exactly one structure may have no parent", r.id), &[&r.id]));
        } else if r.kind != StructureKind::Torso {
            diags.push(err("anatomy.grammar.root", format!("the root `{}` must be a torso", r.id), &[&r.id]));
        } else if r.symmetry == Symmetry::Pair || r.requires_feature.is_some() {
            diags.push(err("anatomy.grammar.root", format!("the root `{}` must be a single, always-present structure", r.id), &[&r.id]));
        }
    }

    for (i, s) in structures.iter().enumerate() {
        if s.kind == StructureKind::Digit {
            diags.push(
                err("anatomy.grammar.digit", format!("`{}` declares a digit structure; digits are generated from their limb", s.id), &[&s.id])
                    .hint("set `digits`, `foot_form`, `dewclaw`, `claw_length` and `webbing` on the limb instead"),
            );
            continue;
        }
        // Parameters.
        let known = params_of(s.kind);
        for name in s.params.keys() {
            if !known.iter().any(|p| p.name == name) {
                diags.push(
                    err("anatomy.unknown_param", format!("`{}` has no parameter `{name}` for kind {:?}", s.id, s.kind), &[&s.id])
                        .hint("see docs/geometry.md for the parameters of each kind"),
                );
            }
        }

        // Feature-gated structures need an `emerge` transition.
        if let Some(f) = &s.requires_feature {
            if !has_transition(species, TransitionKind::Emerge, &s.id) {
                diags.push(
                    err(
                        "anatomy.grammar.transition",
                        format!("`{}` requires feature `{f}` but the species lists no `emerge` transition for it", s.id),
                        &[&s.id],
                    )
                    .hint("add {\"kind\": \"emerge\", \"structure\": ...} to topology_transitions"),
                );
            }
        }

        let Some(parent_id) = &s.parent else {
            continue;
        };
        let Some(pi) = structures.iter().position(|o| &o.id == parent_id) else {
            diags.push(err("anatomy.grammar.parent_order", format!("`{}` names parent `{parent_id}`, which is not declared", s.id), &[&s.id]));
            continue;
        };
        if pi >= i {
            diags.push(err("anatomy.grammar.parent_order", format!("`{}` is declared before its parent `{parent_id}`", s.id), &[&s.id, parent_id]));
            continue;
        }
        let parent = &structures[pi];
        if !parent_kinds(s.kind).contains(&parent.kind) {
            diags.push(err(
                "anatomy.grammar.parent_kind",
                format!("a {:?} cannot attach to a {:?} (`{}` on `{parent_id}`)", s.kind, parent.kind, s.id),
                &[&s.id, parent_id],
            ));
            continue;
        }
        if parent.symmetry == Symmetry::Pair {
            diags.push(err(
                "anatomy.grammar.parent_kind",
                format!("`{}` attaches to the paired structure `{parent_id}`; parents must be single", s.id),
                &[&s.id, parent_id],
            ));
            continue;
        }
        let anchor = s.anchor.as_deref().unwrap_or("");
        if anchor_use(parent.kind, s.symmetry, anchor).is_none() {
            diags.push(
                err("anatomy.grammar.anchor", format!("`{parent_id}` offers no anchor `{anchor}` for `{}`", s.id), &[&s.id, parent_id])
                    .hint("see docs/geometry.md for the anchors of each kind"),
            );
        }
    }

    // Removals and truncations must be allowed by the species.
    let lookup = |node: &str| structures.iter().find(|s| node_ids(&s.id, s.symmetry).iter().any(|n| n == node)).map(|s| s.id.as_str());
    for node in &state.removed {
        if let Some(sid) = lookup(node) {
            if !has_transition(species, TransitionKind::Loss, sid) {
                diags.push(err("anatomy.grammar.transition", format!("node `{node}` is removed but `{sid}` has no `loss` transition"), &[sid, node]));
            }
        }
    }
    for node in state.truncated.keys() {
        if let Some(sid) = lookup(node) {
            if !has_transition(species, TransitionKind::Truncate, sid) {
                diags.push(err("anatomy.grammar.transition", format!("node `{node}` is truncated but `{sid}` has no `truncate` transition"), &[sid, node]));
            }
        }
    }
    diags
}

/// Which structures exist in this development state (feature active and parent present).
pub(crate) fn active_structures(species: &SpeciesDefinition, state: &DevelopmentState) -> Vec<bool> {
    let structures = &species.body_plan.structures;
    let mut active: Vec<bool> = Vec::with_capacity(structures.len());
    for s in structures {
        let feature_ok = s.kind != StructureKind::Digit && s.requires_feature.as_ref().is_none_or(|f| state.features.contains_key(f));
        let parent_ok = match &s.parent {
            None => true,
            Some(p) => structures.iter().position(|o| &o.id == p).is_some_and(|pi| pi < active.len() && active[pi]),
        };
        active.push(feature_ok && parent_ok);
    }
    active
}
