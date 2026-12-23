//! Channel masks for masked sampling: the channels a caller needs, closed over what they are
//! computed from (driver sources, and the attitudes whose expansion writes them).

use crate::compiled::CompiledPerformance;
use crate::types::ChannelId;
use thrum_gen_rig::DenseState;

/// The channels [`crate::sample_channels_into`] computes, built against one compiled
/// performance. Construction closes the requested set over its dependencies, so every channel
/// the mask contains comes out exactly as [`crate::sample_channels`] would give it; channels it
/// does not contain hold their neutral values. `goals` says whether the frame's active goals and
/// follower samples are computed too (they read the whole state).
#[derive(Clone, Debug, PartialEq)]
pub struct ChannelMask {
    bits: Vec<bool>,
    goals: bool,
}

impl ChannelMask {
    /// Every channel, with goals and followers: the same frame as `sample_channels`.
    pub fn all(compiled: &CompiledPerformance) -> ChannelMask {
        ChannelMask { bits: vec![true; compiled.channel_count()], goals: true }
    }

    /// The given channels and what they are computed from, without goals or followers. Ids out
    /// of range are ignored.
    pub fn of(compiled: &CompiledPerformance, channels: impl IntoIterator<Item = ChannelId>) -> ChannelMask {
        let mut bits = vec![false; compiled.channel_count()];
        for c in channels {
            if let Some(b) = bits.get_mut(c.index()) {
                *b = true;
            }
        }
        close(compiled, &mut bits);
        ChannelMask { bits, goals: false }
    }

    /// The channels with these names (unknown names are ignored), without goals or followers.
    pub fn of_names<'a>(compiled: &CompiledPerformance, names: impl IntoIterator<Item = &'a str>) -> ChannelMask {
        let ids: Vec<ChannelId> = names.into_iter().filter_map(|n| compiled.channel_id(n)).collect();
        ChannelMask::of(compiled, ids)
    }

    /// The same channels, with goals and followers computed or not.
    pub fn with_goals(mut self, goals: bool) -> ChannelMask {
        self.goals = goals;
        self
    }

    pub fn contains(&self, channel: ChannelId) -> bool {
        self.bits.get(channel.index()).copied().unwrap_or(false)
    }

    pub fn goals(&self) -> bool {
        self.goals
    }

    /// Every channel is in the mask.
    pub fn is_all(&self) -> bool {
        self.bits.iter().all(|b| *b)
    }

    /// The channels in the mask, after closure.
    pub fn channels(&self) -> impl Iterator<Item = ChannelId> + '_ {
        self.bits.iter().enumerate().filter(|(_, b)| **b).map(|(i, _)| ChannelId(i as u32))
    }

    pub(crate) fn bit(&self, c: u32) -> bool {
        self.bits.get(c as usize).copied().unwrap_or(false)
    }

    pub(crate) fn len(&self) -> usize {
        self.bits.len()
    }
}

/// Close a channel set over drivers (a target needs its source) and attitude expansion (a
/// channel an attitude's expansion writes needs that attitude), to a fixed point.
fn close(cp: &CompiledPerformance, bits: &mut [bool]) {
    let targets = attitude_targets(cp);
    loop {
        let mut grew = false;
        for d in &cp.drivers {
            if bits[d.target as usize] && !bits[d.source as usize] {
                bits[d.source as usize] = true;
                grew = true;
            }
        }
        for (a, written) in &targets {
            if !bits[*a as usize] && written.iter().any(|&c| bits[c as usize]) {
                bits[*a as usize] = true;
                grew = true;
            }
        }
        if !grew {
            break;
        }
    }
}

/// The channels each attitude's expansion writes, found by expanding each attitude alone away
/// from neutral in both directions.
fn attitude_targets(cp: &CompiledPerformance) -> Vec<(u32, Vec<u32>)> {
    let neutral = &cp.table.neutral;
    cp.attitude_channels
        .iter()
        .map(|&a| {
            let mut written = Vec::new();
            for delta in [1.0f32, -1.0] {
                let mut dense = DenseState(neutral.clone());
                dense.0[a as usize] += delta;
                thrum_gen_rig::expand_attitudes_dense(&cp.solver.0, &mut dense);
                for (i, (v, n)) in dense.0.iter().zip(neutral).enumerate() {
                    if i != a as usize && v != n && !written.contains(&(i as u32)) {
                        written.push(i as u32);
                    }
                }
            }
            (a, written)
        })
        .collect()
}
