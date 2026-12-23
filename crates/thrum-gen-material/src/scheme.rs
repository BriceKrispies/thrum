//! Marking schemes: a small library of authored marking elements placed by anatomy and combined
//! into a design that individuals of one archetype share and vary within.
//!
//! A scheme is a list of [`Placed`] elements. Each element is one of the marking programs of
//! `marking.rs` (`mask`, `blaze`, `cap`, `bib`, `socks`, `saddle`, `tail_tip`, `tail_rings`,
//! `ear_tips`, `dorsal_stripe`, `flank_spots`, `gloves`), drawn in one of the four palette roles
//! (primary, secondary, accent, dark), with per-individual variation of extent, edge style and
//! shape variant, and at most one deliberate asymmetry.
//!
//! Nothing here draws a random number: the variation comes from hashing values the descriptor
//! already carries (the pattern seed, the palette id), so adding the scheme changes no other draw.
//!
//! The mapping from the older descriptor vocabulary:
//!
//! * `marking:*` region rules keep working: a program the scheme also wants keeps its colour and
//!   strength; programs outside the scheme are kept unless they contradict it (`mask`/`blaze`,
//!   `saddle`/`dorsal_stripe`, `socks`/`points`), and at most five elements are drawn.
//! * pattern `none`: the archetype signature alone.
//! * pattern `spots`: signature plus `flank_spots` (a graded row on the flank), replacing the
//!   lattice of spots.
//! * pattern `patches`: signature plus `cap` and `saddle` (clean shaped patches), replacing the
//!   blobs.
//! * pattern `stripes`: unchanged (streaks), signature as for `none`.
//! * `rosettes` and `brindle` markings are whole-coat patterns: the scheme then leaves out the
//!   back and flank elements (`saddle`, `dorsal_stripe`, `flank_spots`).

use crate::marking::{Body, Edge, MarkingF, Program};
use crate::noise::{mix64, unit};
use crate::vmath::*;
use thrum_gen_core::species::PatternKind;

/// Palette role of a marking colour. `Primary` is the coat itself, so no element is drawn in it, but
/// a document may name it.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Role {
    Primary,
    Secondary,
    Accent,
    Dark,
    /// The colour of the ears.
    Ear,
    /// The colour of spots and patches.
    Spot,
}

/// The colour roles of an individual.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Roles {
    pub primary: V3,
    pub secondary: V3,
    pub accent: V3,
    pub dark: V3,
    pub ear: V3,
    pub spot: V3,
}

impl Roles {
    pub(crate) fn new(base: V3, belly: V3, accent: V3) -> Roles {
        Roles {
            primary: base,
            secondary: belly,
            accent,
            dark: lerp3(scale3(accent, 0.5), [0.08, 0.05, 0.04], 0.45),
            ear: scale3(base, 0.6),
            spot: lerp3(base, accent, 0.6),
        }
    }
    /// The roles with the colours of an authored look.
    pub(crate) fn with_look(mut self, look: &Look) -> Roles {
        self.ear = look.ear;
        self.spot = look.spot;
        self
    }
    fn get(&self, r: Role) -> V3 {
        match r {
            Role::Primary => self.primary,
            Role::Secondary => self.secondary,
            Role::Accent => self.accent,
            Role::Dark => self.dark,
            Role::Ear => self.ear,
            Role::Spot => self.spot,
        }
    }
}

// ---------------------------------------------------------------- authored looks

const fn hex(r: u8, g: u8, b: u8) -> V3 {
    [r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0]
}

/// The palette sampled from the dog benchmark's visual target (`examples/reference/dog-target.md`).
/// A look derives its colours from the individual's own coat by the *ratio* of these colours to the
/// target coat, so a different coat keeps the same relationships (darker ear, darker nose) and the
/// target coat itself reproduces the target colours.
pub(crate) mod target {
    use super::{hex, V3};
    pub(crate) const COAT: V3 = hex(0xdb, 0x6d, 0x13);
    /// The ear colour as albedo. The target's dark auburn is `#7e2705`; the renderer's tone mapping
    /// pushes a dark saturated albedo toward pure red, so the albedo is a little browner (more green
    /// and blue) and lands on the target when lit.
    pub(crate) const EAR: V3 = hex(0x78, 0x33, 0x12);
    /// The spot and saddle-patch colour as albedo: the target's `#a44218` to `#aa3c05`, browner so
    /// that it does not render red-orange.
    pub(crate) const SPOT: V3 = hex(0x9a, 0x48, 0x1e);
    pub(crate) const NOSE: V3 = hex(0x4e, 0x1f, 0x0c);
    pub(crate) const NAIL: V3 = hex(0x68, 0x33, 0x21);
}

/// One element of an authored look.
#[derive(Clone, Copy, Debug)]
pub(crate) struct LookElem {
    pub program: Program,
    pub role: Role,
    pub strength: f32,
    pub edge: Edge,
    /// Share of the limb's own arc (socks).
    pub reach: f32,
    /// Share of the ear's length over which its colour fades in from the root.
    pub fade: f32,
    /// Blotches (saddle); `0` is one blanket.
    pub patches: u8,
}

const fn elem(program: Program, role: Role, strength: f32, edge: Edge) -> LookElem {
    LookElem { program, role, strength, edge, reach: 0.0, fade: 0.0, patches: 0 }
}

/// The look of the `soft`/`plump` round archetype, as data: cream underside, ruff and legs, round
/// brown spots on the cheeks and forehead, brown saddle patches with soft clear edges, ears in the
/// ear colour fading in from the root (so the colour change is inside the ear, not on the part
/// boundary).
const ROUND_LOOK: [LookElem; 6] = [
    elem(Program::Underside, Role::Secondary, 0.85, Edge::Feathered),
    elem(Program::Bib, Role::Secondary, 0.9, Edge::Scalloped),
    LookElem { reach: 0.75, ..elem(Program::Socks, Role::Secondary, 0.9, Edge::Scalloped) },
    LookElem { patches: 3, ..elem(Program::Saddle, Role::Spot, 0.8, Edge::Feathered) },
    elem(Program::CheekSpots, Role::Spot, 0.85, Edge::Feathered),
    LookElem { fade: 0.14, ..elem(Program::Ears, Role::Ear, 0.95, Edge::Clean) },
];

/// The authored look of one individual: its elements and the colours derived from its coat.
#[derive(Clone, Debug)]
pub(crate) struct Look {
    pub elems: Vec<LookElem>,
    pub ear: V3,
    pub spot: V3,
    pub nose: V3,
    pub nail: V3,
    /// Iris colour at the pupil edge and at the rim: the individual's own eye colour, taken as it is
    /// (the look never pulls it toward the coat's complement), and a deeper, redder shade of it.
    pub iris_inner: V3,
    pub iris_rim: V3,
    /// Roughness of the nose pad (glossy, with a soft highlight).
    pub nose_roughness: f32,
    /// Roughness of the coat (matte), used when the art direction names none.
    pub coat_roughness: f32,
}

/// The rim colour of an iris of colour `inner`: the same hue turned a little toward red, a touch more
/// saturated and about 40 % of the value (`#c8881a` gives `#532f0e`-like deep brown).
pub(crate) fn iris_rim_of(inner: V3) -> V3 {
    let h = rgb_to_hsv(inner);
    hsv_to_rgb([(h[0] - 0.02).rem_euclid(1.0), (h[1] * 1.03).min(1.0), h[2] * 0.42])
}

/// Highlights painted into the iris, in coordinates of the iris radius: `x` toward the viewer's right
/// and `y` up, both measured from the iris centre as seen along the gaze. A large one upper left and a
/// small one lower right, as in the dog benchmark's target. Returns `(large, small)` coverage `0..1`,
/// each a crisp disc with a short soft edge.
pub(crate) fn iris_highlights(x: f32, y: f32) -> (f32, f32) {
    let disc = |cx: f32, cy: f32, r: f32| -> f32 {
        let d = ((x - cx).powi(2) + (y - cy).powi(2)).sqrt();
        1.0 - smooth(r - 0.035, r + 0.035, d)
    };
    (disc(-0.34, 0.36, 0.25), disc(0.30, -0.34, 0.1))
}

/// One painted catch-light from the face vocabulary: radius (iris radii), clock position seen from
/// the front (12 at the top, 3 toward the viewer's right), distance from the iris centre (iris
/// radii) and edge sharpness. Coverage `0..1` at `(x, y)` in the frame of [`iris_highlights`].
pub(crate) fn highlight_disc(x: f32, y: f32, size: f32, clock: f32, radius: f32, sharpness: f32) -> f32 {
    if size <= 0.0 {
        return 0.0;
    }
    let a = clock / 12.0 * std::f32::consts::TAU;
    let (cx, cy) = (radius * a.sin(), radius * a.cos());
    let d = ((x - cx).powi(2) + (y - cy).powi(2)).sqrt();
    let edge = (0.1 * (1.0 - sharpness.clamp(0.0, 1.0))).max(0.004);
    1.0 - smooth(size - edge, size + edge, d)
}

/// The coat colour carried over to `target` by the ratio `target / target::COAT` per channel.
fn by_ratio(base: V3, target: V3) -> V3 {
    let r = |k: usize| sat(base[k] * target[k] / target::COAT[k].max(1e-3));
    [r(0), r(1), r(2)]
}

/// The look of an archetype, or `None` for archetypes that have none. `art` reads art-direction
/// values; a colour can be overridden by `look.<role>.r|g|b` (roles `ear`, `spot`, `nose`, `nail`).
pub(crate) fn look_for(archetype: &str, upright: bool, base: V3, eye: V3, art: &dyn Fn(&str) -> Option<f32>) -> Option<Look> {
    if upright || !matches!(archetype, "soft" | "plump") {
        return None;
    }
    let overridden = |role: &str| -> Option<V3> {
        match (art(&format!("look.{role}.r")), art(&format!("look.{role}.g")), art(&format!("look.{role}.b"))) {
            (Some(r), Some(g), Some(b)) => Some([sat(r), sat(g), sat(b)]),
            _ => None,
        }
    };
    let colour = |role: &str, target: V3| -> V3 { overridden(role).unwrap_or_else(|| by_ratio(base, target)) };
    let iris_inner = overridden("iris").unwrap_or(eye);
    // Per-element art values (`marking.<element>.strength|reach|fade`) adjust the authored look; a
    // critique recommendation names them.
    let mut elems = ROUND_LOOK.to_vec();
    for e in elems.iter_mut() {
        let name = e.program.name();
        let key = |tail: &str| format!("marking.{name}.{tail}");
        if let Some(v) = art(&key("strength")) {
            e.strength = v.clamp(0.0, 1.0);
        }
        if let Some(v) = art(&key("reach")) {
            e.reach = v.clamp(0.0, 1.0);
        }
        if let Some(v) = art(&key("fade")) {
            e.fade = v.clamp(0.0, 1.0);
        }
    }
    Some(Look {
        elems,
        ear: colour("ear", target::EAR),
        spot: colour("spot", target::SPOT),
        nose: colour("nose", target::NOSE),
        nail: colour("nail", target::NAIL),
        iris_inner,
        iris_rim: overridden("iris_rim").unwrap_or_else(|| iris_rim_of(iris_inner)),
        nose_roughness: art("look.nose_roughness").map_or(0.3, |r| r.clamp(0.05, 1.0)),
        coat_roughness: art("look.coat_roughness").map_or(0.88, |r| r.clamp(0.05, 1.0)),
    })
}

/// One element of a scheme.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Placed {
    pub program: Program,
    pub role: Role,
}

/// The signature of an archetype: the elements its individuals share.
pub(crate) fn signature(archetype: &str, upright: bool, h: u64) -> Vec<Placed> {
    use Program::*;
    use Role::*;
    let p = |program, role| Placed { program, role };
    if upright {
        return vec![p(Cap, Accent), p(Mask, Dark), p(Bib, Secondary), p(Socks, Dark), p(Gloves, Dark)];
    }
    let id = match archetype {
        "soft" | "plump" => 0,
        "keen" => 1,
        "sturdy" => 2,
        "lithe" => 3,
        _ => (h >> 5) as usize % 4,
    };
    match id {
        0 => vec![p(Mask, Dark), p(Bib, Secondary), p(Socks, Secondary)],
        1 => vec![p(Blaze, Secondary), p(Saddle, Accent), p(TailTip, Secondary)],
        2 => vec![p(Cap, Accent), p(Bib, Secondary), p(EarTips, Dark), p(Socks, Dark)],
        _ => vec![p(DorsalStripe, Dark), p(FlankSpots, Accent), p(Socks, Secondary), p(TailTip, Dark)],
    }
}

/// Draw order: large shapes first, details on top.
fn layer(p: Program) -> u8 {
    use Program::*;
    match p {
        Belly | Underside => 0,
        Cap | Saddle | Bib | DorsalStripe | Rosettes | Brindle | Points => 1,
        Mask | Blaze | Socks | Gloves => 2,
        TailRings | TailTip | EarTips | FlankSpots | Ears | CheekSpots => 3,
    }
}

fn conflicts(a: Program, b: Program) -> bool {
    use Program::*;
    matches!(
        (a, b),
        (Mask, Blaze)
            | (Blaze, Mask)
            | (Saddle, DorsalStripe)
            | (DorsalStripe, Saddle)
            | (Socks, Points)
            | (Points, Socks)
            | (CheekSpots, Mask)
            | (Mask, CheekSpots)
            | (Underside, Belly)
            | (Belly, Underside)
    )
}

/// Compose the markings of an individual: the archetype's signature elements, the legacy markings
/// that fit it, and the elements a legacy pattern id maps to. Returns the markings in draw order
/// and whether the legacy pattern shapes were replaced (so they should not be drawn again).
#[allow(clippy::too_many_arguments)]
pub(crate) fn compose(
    designed: bool,
    archetype: &str,
    pattern: PatternKind,
    palette_id: &str,
    pattern_seed: u64,
    body: &Body,
    roles: &Roles,
    legacy: &[MarkingF],
    look: Option<&Look>,
) -> (Vec<MarkingF>, bool) {
    // Without a solved design (no archetype) the descriptor is drawn exactly as it says.
    if !designed {
        return (legacy.to_vec(), false);
    }
    let mut h = mix64(pattern_seed ^ 0x5C4E_4D45);
    for b in palette_id.bytes() {
        h = mix64(h ^ b as u64);
    }
    // An authored look is the design of its archetype: the document's markings that repeat or
    // contradict one of its elements give way to it.
    let legacy_all = legacy;
    let legacy_kept: Vec<MarkingF>;
    let legacy: &[MarkingF] = match look {
        Some(l) => {
            legacy_kept = legacy_all.iter().filter(|m| !l.elems.iter().any(|e| e.program == m.program || conflicts(e.program, m.program))).cloned().collect();
            &legacy_kept
        }
        None => legacy_all,
    };
    let mut elems: Vec<Placed> = match look {
        Some(l) => l.elems.iter().map(|e| Placed { program: e.program, role: e.role }).collect(),
        None => signature(archetype, body.upright, h),
    };
    // What the document asks for wins over the signature where they contradict.
    if look.is_none() {
        elems.retain(|e| !legacy.iter().any(|m| m.program != e.program && conflicts(m.program, e.program)));
    }

    let whole_coat = legacy.iter().any(|m| matches!(m.program, Program::Rosettes | Program::Brindle));
    if whole_coat {
        elems.retain(|e| !matches!(e.program, Program::Saddle | Program::DorsalStripe | Program::FlankSpots));
    }
    let mut replaced = false;
    let add = |elems: &mut Vec<Placed>, program, role| {
        if !elems.iter().any(|e| e.program == program) && !elems.iter().any(|e| conflicts(e.program, program)) {
            elems.push(Placed { program, role });
        }
    };
    match pattern {
        // A look has its own spots and patches: the legacy pattern shapes give way to them.
        PatternKind::Spots | PatternKind::Patches if look.is_some() => replaced = true,
        PatternKind::Spots if !body.upright => {
            add(&mut elems, Program::FlankSpots, Role::Accent);
            replaced = true;
        }
        PatternKind::Patches => {
            add(&mut elems, Program::Cap, Role::Accent);
            add(&mut elems, Program::Saddle, Role::Accent);
            replaced = true;
        }
        _ => {}
    }

    // Legacy markings are all kept, so the signature only adds up to five elements in all.
    if look.is_none() {
        let room = 5usize.saturating_sub(legacy.iter().filter(|m| !elems.iter().any(|e| e.program == m.program)).count());
        elems.truncate(room.max(1));
    }
    let mut out: Vec<MarkingF> = Vec::new();
    for (k, e) in elems.iter().enumerate() {
        let hk = mix64(h ^ (k as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let var = unit(hk);
        let extent = 0.88 + 0.24 * unit(mix64(hk ^ 1));
        let eu = unit(mix64(hk ^ 2));
        let big = matches!(e.program, Program::Cap | Program::Saddle | Program::Bib | Program::Mask);
        let edge = if eu < 0.6 || !big {
            Edge::Clean
        } else if eu < 0.85 || e.program == Program::Mask {
            Edge::Scalloped
        } else {
            Edge::Feathered
        };
        let authored = look.and_then(|l| l.elems.iter().find(|x| x.program == e.program));
        let (color, strength) = match (authored, legacy.iter().find(|m| m.program == e.program)) {
            (Some(a), _) => (roles.get(e.role), a.strength),
            (None, Some(m)) => (m.color, m.strength.max(0.7)),
            (None, None) => (roles.get(e.role), 0.72),
        };
        let mut m = MarkingF::new(e.program, "scheme", color, strength, (var * 65536.0) as i32);
        m.var = var;
        m.extent = extent;
        m.edge = edge;
        m.variant = ((hk >> 20) % 3) as u8;
        m.seed = mix64(hk ^ 3);
        if let Some(a) = authored {
            m.edge = a.edge;
            m.reach = a.reach;
            m.fade = a.fade;
            m.patches = a.patches;
            m.multi = a.patches > 0 || m.multi;
        }
        out.push(m);
    }
    // At most one deliberate asymmetry: one sock pair-side, when the dice say so (never in an
    // authored look, which is symmetric).
    if look.is_none() && unit(mix64(h ^ 0xA5)) < 0.25 {
        let side = if mix64(h ^ 0xA6) & 1 == 0 { 1 } else { -1 };
        if let Some(m) = out.iter_mut().find(|m| m.program == Program::Socks) {
            m.side = side;
        }
    }
    // Legacy markings that fit: whole-coat patterns and details, never contradicting the scheme.
    for m in legacy {
        if out.iter().any(|o| o.program == m.program) {
            continue;
        }
        out.push(m.clone());
    }
    out.sort_by_key(|m| layer(m.program));
    (out, replaced)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hexf(s: &str) -> V3 {
        let n = u32::from_str_radix(s.trim_start_matches('#'), 16).expect("hex");
        hex((n >> 16) as u8, (n >> 8) as u8, n as u8)
    }

    fn close(a: V3, b: V3, tol: f32) -> bool {
        (0..3).all(|k| (a[k] - b[k]).abs() <= tol)
    }

    /// Art direction can override a look colour outright.
    #[test]
    fn a_look_colour_can_be_overridden_by_art_values() {
        let art = |k: &str| match k {
            "look.nose.r" => Some(0.1),
            "look.nose.g" => Some(0.2),
            "look.nose.b" => Some(0.3),
            _ => None,
        };
        let l = look_for("soft", false, target::COAT, hexf("#c8881a"), &art).expect("look");
        assert!(close(l.nose, [0.1, 0.2, 0.3], 1e-6));
    }
}
