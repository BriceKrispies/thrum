//! Merge and prune of the corrective targets (section 5.4).

use crate::spec::{Budget, DeformSpec, ElementSpec};
use serde::{Deserialize, Serialize};
use thrum_gen_core::revlog::canonical_document_bytes;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MergedGroup {
    pub target: String,
    pub members: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DroppedTarget {
    pub target: String,
    /// Residual reduction in reference lengths squared.
    pub gain: f32,
}

#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BudgetReport {
    pub merged: Vec<MergedGroup>,
    /// Target names kept, in target order.
    pub kept: Vec<String>,
    pub dropped: Vec<DroppedTarget>,
    /// `rms_rel` over all fit sample poses and target vertices with the kept targets.
    pub residual_kept: f32,
    /// The same with every target.
    pub residual_all: f32,
}

/// Driver key, sculpt, mergeable, members.
type Group = (Option<Vec<u8>>, bool, bool, Vec<usize>);

/// Group correctives `(element, is_sculpt, mergeable)` given in document order: members with
/// equal drivers (canonical JSON) and the same recipe kind, both mergeable, form one group. Groups
/// are ordered by their first member.
pub(crate) fn merge_groups(spec: &DeformSpec, items: &[(usize, bool, bool)]) -> Vec<Vec<usize>> {
    let driver_key = |e: usize| -> Option<Vec<u8>> {
        match &spec.elements[e].spec {
            ElementSpec::Corrective(c) => canonical_document_bytes(&c.driver).ok(),
            _ => None,
        }
    };
    let mut groups: Vec<Group> = Vec::new();
    for &(e, sculpt, mergeable) in items {
        let key = driver_key(e);
        let found = groups.iter_mut().find(|g| mergeable && g.2 && g.1 == sculpt && g.0.is_some() && g.0 == key);
        match found {
            Some(g) => g.3.push(e),
            None => groups.push((key, sculpt, mergeable, vec![e])),
        }
    }
    groups.into_iter().map(|g| g.3).collect()
}

/// Which targets `(name, is_sculpt, delta vertices, gain)` are kept. Sculpt targets are always
/// kept and count toward `max_targets`; fit targets are walked by gain descending (ties by name).
pub(crate) fn prune(budget: &Budget, rows: &[(String, bool, u32, f32)]) -> Vec<bool> {
    let mut keep: Vec<bool> = rows.iter().map(|r| r.1).collect();
    let mut count = rows.iter().filter(|r| r.1).count() as u64;
    let mut verts: u64 = rows.iter().filter(|r| r.1).map(|r| r.2 as u64).sum();
    let mut order: Vec<usize> = (0..rows.len()).filter(|&i| !rows[i].1).collect();
    order.sort_by(|&a, &b| rows[b].3.total_cmp(&rows[a].3).then(rows[a].0.cmp(&rows[b].0)));
    for i in order {
        let within_count = count < budget.max_targets as u64;
        let within_verts = budget.max_delta_vertices == 0 || verts + rows[i].2 as u64 <= budget.max_delta_vertices as u64;
        if within_count && within_verts {
            keep[i] = true;
            count += 1;
            verts += rows[i].2 as u64;
        }
    }
    keep
}
