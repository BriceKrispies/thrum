//! The idle scheduler (docs/stage.md section 11): a seeded stream of proposals for nodes with a
//! `Schedule`. One draw per (stage seed, node, occurrence), never dependent on the tick or on
//! other nodes; a proposal becomes a request `sched.<node>.<n>` decided in the next step.

use super::types::*;
use super::Stage;
use thrum_gen_core::StreamDomain;
use thrum_gen_graph::{Compatibility, NodeKind};
use thrum_gen_perform::SIM_DT;

/// The draw `u in [0, 1)` of a node's occurrence.
fn draw(seed: u64, node: &str, occurrence: u32) -> f64 {
    let mut s = StreamDomain::new(seed, "ontogen-stage", 1, "stage.scheduler").path(node).event(&occurrence.to_string()).stream();
    (s.next_u64() >> 11) as f64 / (1u64 << 53) as f64
}

impl Stage<'_> {
    fn interval_ticks(&self, node: &str, occurrence: u32) -> u64 {
        let Some(s) = self.graph.node(node).and_then(|n| n.schedule.as_ref()) else { return u64::MAX };
        let u = draw(self.seed, node, occurrence);
        let (lo, hi) = (f64::from(s.every_s[0]), f64::from(s.every_s[1].max(s.every_s[0])));
        (f64::from(thrum_gen_perform::SIM_RATE) * (lo + u * (hi - lo))).round().max(1.0) as u64
    }

    pub(crate) fn init_scheduler(&mut self) {
        let ids: Vec<String> =
            self.graph.performances.iter().filter(|n| n.schedule.is_some() && !self.unbound.contains_key(&n.id)).map(|n| n.id.clone()).collect();
        for id in ids {
            let due = self.interval_ticks(&id, 0);
            self.state.scheduler.nodes.insert(id, ScheduleEntry { due, occurrence: 0, cooldown_until: 0 });
        }
    }

    /// Mind's hint that nothing should be proposed before `tick`.
    pub fn set_quiet_until(&mut self, tick: u64) {
        self.state.scheduler.quiet_until = tick;
    }

    /// Sub-step (k).
    pub(crate) fn schedule(&mut self) {
        let tick = self.state.tick;
        if tick < self.state.scheduler.quiet_until || self.state.bridge.is_some() {
            return;
        }
        if !self.state.inbox.is_empty() || !self.state.pending.is_empty() {
            return;
        }
        let ids: Vec<String> = self.state.scheduler.nodes.keys().cloned().collect();
        let mut chosen: Option<(String, u32)> = None;
        for id in ids {
            let e = self.state.scheduler.nodes[&id].clone();
            if e.due > tick || e.cooldown_until > tick {
                continue;
            }
            let Some(node) = self.graph.node(&id).cloned() else { continue };
            let sched = node.schedule.clone().unwrap_or_else(|| unreachable!());
            if let Some(m) = self.state.scheduler.mind_tick {
                if tick < m + (sched.mind_cooldown_s / SIM_DT).round() as u64 {
                    continue;
                }
            }
            let running = self.state.activities.iter().any(|a| a.node == id) || self.state.actions.iter().any(|a| a.node == id);
            if running {
                // Re-drawn from now: the interval runs from the end of what is running.
                if let Some(x) = self.state.scheduler.nodes.get_mut(&id) {
                    x.due = tick + 1;
                }
                continue;
            }
            let intended = self.intended_posture().clone();
            if !Self::holds_true(&node, &intended) {
                continue;
            }
            if node.kind != NodeKind::Activity && node.kind != NodeKind::Action {
                continue;
            }
            let ok = match self.verdict(&node) {
                Compatibility::Compatible {} | Compatibility::Yielding { .. } => true,
                Compatibility::Accommodation { .. } => sched.allow_accommodation,
                Compatibility::Exclusive { .. } => false,
            };
            if !ok {
                continue;
            }
            chosen = Some((id.clone(), e.occurrence));
            break;
        }
        let Some((id, occ)) = chosen else { return };
        let next = self.interval_ticks(&id, occ + 1);
        let cooldown = self.graph.node(&id).and_then(|n| n.schedule.as_ref()).map_or(0, |s| (s.cooldown_s / SIM_DT).round() as u64);
        if let Some(x) = self.state.scheduler.nodes.get_mut(&id) {
            x.occurrence = occ + 1;
            x.due = tick + 1 + next;
            x.cooldown_until = tick + 1 + cooldown;
        }
        let r = StageRequest::node(format!("sched.{id}.{occ}"), id);
        let _ = self.enqueue(r, RequestOrigin::Scheduler);
    }
}
