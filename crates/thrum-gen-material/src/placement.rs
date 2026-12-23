//! Part-anchored placement of the marking elements.
//!
//! Every element evaluates a signed distance per part and blends them by the part membership
//! weights, so the element is one continuous shape in 3D: parts only decide where it applies, and
//! the edge falls by the element's own measure (a share of a limb's arc, a dorsal-ness threshold,
//! a fraction of a part's span), inside a part rather than on its boundary.

use crate::marking::{shrink, styled, warp, Body, Cover, MarkingF, Program, Pt};
use crate::noise::{mix64, unit};
use crate::parts::{PartField, Region};
use crate::vmath::*;

/// Signed distance (metres) a part contributes where the element does not apply to it: well
/// outside, so a blend across the part boundary fades out over the blur, never steps.
const FAR: f32 = 0.12;

/// Cover of marking `m` placed by the parts around `s`, or `None` when the element has no part
/// placement or the mesh lacks the parts it needs (the analytic placement is used then).
pub(crate) fn part_cover(m: &MarkingF, b: &Body, irr: f32, s: &Pt, cov: f32, pf: &PartField) -> Option<Cover> {
    match m.program {
        Program::Socks => socks(m, irr, s, cov, pf),
        Program::Bib => bib(m, b, irr, s, cov, pf),
        Program::Underside | Program::Belly => underside(m, b, irr, s, cov, pf),
        Program::Saddle => saddle(m, b, irr, s, cov, pf),
        Program::Mask | Program::CheekSpots => spots(m, irr, s, cov, pf),
        Program::Cap => cap(m, b, irr, s, cov, pf),
        Program::TailTip => tail_tip(m, b, irr, s, cov, pf),
        Program::Ears => ears(m, s, pf),
        _ => None,
    }
}

/// Boots on every limb part: the top edge is a share of that limb's own arc (sole to girdle), so
/// legs of different lengths carry the same proportion of sock.
fn socks(m: &MarkingF, irr: f32, s: &Pt, cov: f32, pf: &PartField) -> Option<Cover> {
    if !pf.table.has(Region::Limb) {
        return None;
    }
    let g = pf.weight(|c| c.region == Region::Limb);
    if g <= 0.0 {
        return Some(Cover::default());
    }
    let (u, len) = pf.frame_u(Region::Limb, s.p)?;
    let reach = if m.reach > 0.0 { m.reach } else { 0.3 };
    let top = reach * (0.85 + 0.3 * m.var);
    let size = top * len;
    let d = (u - top) * len + warp(m.seed ^ 0x51, s.p, size, irr) + shrink(cov, size) + 0.1 * (1.0 - g);
    Some(styled(m, s, d))
}

/// The throat and chest ruff: the underside and front of the neck, the front of the ribcage from
/// a fraction of the ribcage's own span, and a little under the jaw and cheeks.
fn bib(m: &MarkingF, b: &Body, irr: f32, s: &Pt, cov: f32, pf: &PartField) -> Option<Cover> {
    if !(pf.table.has(Region::Neck) || pf.table.has(Region::Ribcage)) {
        return None;
    }
    let g = pf.weight(|c| matches!(c.region, Region::Neck | Region::Ribcage | Region::Jaw | Region::Cheek));
    if g <= 0.0 {
        return Some(Cover::default());
    }
    let v = -dot(s.n, b.dorsal);
    let front = v.max(dot(s.n, b.spine_dir));
    let sn = b.spine_s(s.p);
    let d = pf.blend(|c, st| match c.region {
        Region::Neck => (0.0 - front) * 0.1,
        Region::Ribcage => {
            let edge = st.s.0 + (0.5 - 0.15 * m.var) * (st.s.1 - st.s.0);
            ((edge - sn) * b.length).max((0.1 - front) * 0.1)
        }
        Region::Jaw => (0.25 - v) * 0.1,
        Region::Cheek => (0.7 - v) * 0.1,
        _ => FAR,
    });
    Some(styled(m, s, d + warp(m.seed ^ 0x91, s.p, 0.3, irr) + shrink(cov, 0.1)))
}

/// The lighter underside, by how far each part's surface faces down: belly, throat, the underside
/// of the muzzle and jaw, the underside of the tail. On the barrel the edge lies at about mid-flank
/// height (the surface turning from facing down to facing up), as a soft wavy line: a slow wave
/// along the spine moves it up and down by a couple of centimetres.
fn underside(m: &MarkingF, b: &Body, irr: f32, s: &Pt, cov: f32, pf: &PartField) -> Option<Cover> {
    let g = pf.weight(|c| c.is_trunk() || matches!(c.region, Region::Neck | Region::Jaw | Region::Muzzle | Region::Cheek | Region::Tail));
    if g <= 0.0 {
        return Some(Cover::default());
    }
    let v = -dot(s.n, b.dorsal);
    let wave = 0.9 * (std::f32::consts::TAU * (b.spine_s(s.p) * b.length / 0.16 + m.var)).sin()
        + 0.5 * (std::f32::consts::TAU * (b.spine_s(s.p) * b.length / 0.07 + 2.0 * m.var)).sin();
    let d = pf.blend(|c, _| {
        let thr = match c.region {
            Region::Pelvis => -0.05,
            Region::Waist => -0.25,
            Region::Ribcage | Region::Trunk => -0.25,
            Region::Neck => 0.0,
            Region::Jaw => 0.1,
            Region::Muzzle => 0.25,
            Region::Cheek => 0.75,
            Region::Tail => 0.15,
            _ => return FAR,
        };
        let wavy = if c.is_trunk() { 0.07 * wave } else { 0.0 };
        (thr + wavy + 0.1 * (m.var - 0.5) - v) * 0.12
    });
    Some(styled(m, s, d + warp(m.seed ^ 0x24, s.p, 0.3, irr) + shrink(cov, 0.05)))
}

/// The saddle on the trunk parts: a blanket between fractions of the trunk's own span, or
/// blotches along the back, their edges by the surface distance from the dorsal line.
fn saddle(m: &MarkingF, b: &Body, irr: f32, s: &Pt, cov: f32, pf: &PartField) -> Option<Cover> {
    let (lo, hi) = pf.table.trunk_span?;
    let g = pf.weight(|c| c.is_trunk());
    if g <= 0.0 {
        return Some(Cover::default());
    }
    let span = (hi - lo).max(1e-3);
    let sn = b.spine_s(s.p);
    let height = (b.back_y - b.belly_y).max(0.05);
    let (d, size) = if m.patches == 0 {
        let dd = dot(s.n, b.dorsal);
        let centre = lo + span * (0.5 + (m.var - 0.5) * 0.05);
        let half = span * (0.38 - 0.03 * m.var) * b.length;
        let thr = 0.15 + 0.3 * m.var;
        let r = 0.025;
        let (qx, qy) = ((sn - centre).abs() * b.length - half + r, (thr - dd) * 0.12 + r);
        ((qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - r, height * 0.4)
    } else {
        let (_, phi, rad) = b.cyl(s.p);
        let arc = phi.abs() * rad;
        let n = m.patches as usize;
        let mut d = f32::MAX;
        for i in 0..n {
            let f = (i as f32 + 0.5) / n as f32;
            let jit = unit(mix64(m.seed ^ ((i as u64 + 1) * 0x9E37))) - 0.5;
            let sc = lo + span * (0.14 + 0.72 * f + 0.08 * jit);
            // Large patches, sized by the body's length: they reach well down the flank.
            let r = (b.length * (0.13 + 0.07 * unit(mix64(m.seed ^ ((i as u64 + 7) * 0x51)))) * m.extent).max(height * 0.15);
            let off = b.length * 0.12 * unit(mix64(m.seed ^ ((i as u64 + 13) * 0x77)));
            let dd = (((sn - sc) * b.length).powi(2) + (arc - off).powi(2)).sqrt() - r;
            d = d.min(dd);
        }
        (d, height * 0.15)
    };
    Some(styled(m, s, d + 0.1 * (1.0 - g) + warp(m.seed ^ 0x22, s.p, size, irr) + shrink(cov, size)))
}

/// Round spots on the cheek and brow parts, each centred on its part and sized by the part's own
/// spread (`mask` makes them larger).
fn spots(m: &MarkingF, irr: f32, s: &Pt, cov: f32, pf: &PartField) -> Option<Cover> {
    if !(pf.table.has(Region::Cheek) || pf.table.has(Region::Brow)) {
        return None;
    }
    let g = pf.weight(|c| matches!(c.region, Region::Cheek | Region::Brow));
    if g <= 0.0 {
        return Some(Cover::default());
    }
    let k = if m.program == Program::Mask { 1.2 } else { 0.8 };
    let jitter = 0.85 + 0.3 * m.var;
    let d = pf.blend(|c, st| match c.region {
        Region::Cheek => dist(s.p, st.centroid) - k * 0.9 * st.rms * jitter,
        Region::Brow => dist(s.p, st.centroid) - k * 0.8 * st.rms * jitter,
        _ => FAR,
    });
    Some(styled(m, s, d + shrink(cov, 0.02) + warp(m.seed ^ 0x31, s.p, 0.02, irr)))
}

/// The top of the skull: dorsal-facing surface of the skull and brow parts, ending at a fraction
/// of the skull's own length from the poll.
fn cap(m: &MarkingF, b: &Body, irr: f32, s: &Pt, cov: f32, pf: &PartField) -> Option<Cover> {
    let (smin, smax) = pf.table.skull_span?;
    let g = pf.weight(|c| matches!(c.region, Region::Skull | Region::Brow));
    if g <= 0.0 {
        return Some(Cover::default());
    }
    let edge = smin + (0.55 + 0.25 * m.var) * (smax - smin);
    let d_front = (b.head_s(s.p) - edge) * b.head_len;
    let d_dorsal = (0.3 - dot(s.n, b.dorsal)) * 0.1;
    let d = d_front.max(d_dorsal) + 0.1 * (1.0 - g);
    Some(styled(m, s, d + warp(m.seed ^ 0x81, s.p, 0.5 * b.head_len, irr) + shrink(cov, 0.3 * b.head_len)))
}

/// The tail tip: along the tail, from a little before the tip part's start.
fn tail_tip(m: &MarkingF, b: &Body, irr: f32, s: &Pt, cov: f32, pf: &PartField) -> Option<Cover> {
    let (t0, _) = pf.table.tail_tip_span?;
    let g = pf.weight(|c| c.region == Region::Tail);
    if g <= 0.0 {
        return Some(Cover::default());
    }
    let lt = match (b.tail_root, b.tail_tip) {
        (Some(r), Some(t)) => dist(r, t),
        _ => return None,
    };
    let u = b.tail_u(s.p)?;
    let edge = t0 - (0.03 + 0.05 * m.var);
    let d = (edge - u) * lt + 0.1 * (1.0 - g);
    Some(styled(m, s, d + warp(m.seed ^ 0xA1, s.p, 0.03, irr) + shrink(cov, 0.15 * lt)))
}

/// The ear parts, fading in from the root along the ear's own length (a hard cut at the part
/// boundary when `fade` is zero).
fn ears(m: &MarkingF, s: &Pt, pf: &PartField) -> Option<Cover> {
    if !pf.table.has(Region::Ear) {
        return None;
    }
    let g = pf.weight(|c| c.region == Region::Ear);
    if g <= 0.0 {
        return Some(Cover::default());
    }
    let ramp = match pf.frame_u(Region::Ear, s.p) {
        Some((u, _)) if m.fade > 0.0 => smooth(0.4 * m.fade, 1.4 * m.fade, u),
        _ => 1.0,
    };
    Some(Cover { mask: smooth(0.25, 0.75, g) * ramp, rim: 0.0 })
}
