//! Semantic part ids of mesh vertices (docs/design-ir.md, section 2).
//!
//! Every output vertex of a mesh carries the index of the part it belongs to
//! (`MeshData::vertex_part` into `MeshData::part_ids`). Ids are derived from the structure the
//! vertex came from, never from geometry indices, so the same structure keeps its id across
//! individuals, regeneration and revisions. The table is sorted, so it is identical for
//! individuals that share a structure.

use crate::body::{Chain, ChainKind};
use std::collections::{BTreeMap, BTreeSet};
use thrum_gen_core::{AnatomyGraph, PartKind};

/// Hands out dense local indices for ids while a mesh is assembled.
#[derive(Default)]
pub(crate) struct Interner {
    list: Vec<String>,
    map: BTreeMap<String, u32>,
}

impl Interner {
    pub fn id(&mut self, s: &str) -> u32 {
        if let Some(&i) = self.map.get(s) {
            return i;
        }
        let i = self.list.len() as u32;
        self.list.push(s.to_string());
        self.map.insert(s.to_string(), i);
        i
    }

    /// The sorted part table (every used id plus `declared`) and the per-vertex indices into it.
    pub fn finish(self, tags: &[u32], declared: &BTreeSet<String>) -> (Vec<String>, Vec<u16>) {
        let mut all: BTreeSet<String> = declared.clone();
        all.extend(self.list.iter().cloned());
        let table: Vec<String> = all.into_iter().collect();
        let pos: BTreeMap<&str, u16> = table.iter().enumerate().map(|(i, s)| (s.as_str(), i.min(u16::MAX as usize) as u16)).collect();
        let remap: Vec<u16> = self.list.iter().map(|s| pos[s.as_str()]).collect();
        let vertex_part = tags.iter().map(|&t| remap[t as usize]).collect();
        (table, vertex_part)
    }
}

fn clean(id: &str) -> String {
    let s: String = id.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '/') { c.to_ascii_lowercase() } else { '_' }).collect();
    if s.is_empty() {
        "body".to_string()
    } else {
        s
    }
}

fn side_of(id: &str) -> Option<&'static str> {
    if id.ends_with(".left") || id.contains(".left.") {
        Some("left")
    } else if id.ends_with(".right") || id.contains(".right.") {
        Some("right")
    } else {
        None
    }
}

/// Coarse part id of a limb chain or node id: `leg.front.left` is `limb.fore.left`.
pub(crate) fn limb_base(id: &str) -> String {
    let side = match side_of(id) {
        Some(s) => format!(".{s}"),
        None => String::new(),
    };
    if id.starts_with("leg.front") {
        format!("limb.fore{side}")
    } else if id.starts_with("leg.hind") {
        format!("limb.hind{side}")
    } else if id.starts_with("arm") {
        format!("limb.arm{side}")
    } else if let Some(rest) = id.strip_prefix("leg.").map(|r| r.split('.').next().unwrap_or(r)).filter(|r| !matches!(*r, "left" | "right")) {
        // A further pair of legs on the same trunk (`leg.mid.left`) is its own part.
        format!("limb.{}{side}", clean(rest))
    } else if id.starts_with("leg") {
        format!("limb.leg{side}")
    } else {
        format!("limb.{}", clean(id))
    }
}

/// The part id of a node whose id the body plan names: `torso` is `body/trunk`, `ear.left` is
/// `head/ear.left`.
fn known_part(id: &str) -> Option<String> {
    match id {
        "torso" => return Some("body/trunk".to_string()),
        "neck" => return Some("body/neck".to_string()),
        "head" => return Some("head".to_string()),
        "jaw" => return Some("head/jaw".to_string()),
        "tail" => return Some("tail".to_string()),
        _ => {}
    }
    if let Some(s) = side_of(id) {
        if id.starts_with("eye.") {
            return Some(format!("head/eye.{s}"));
        }
        if id.starts_with("lid.upper.") || id.starts_with("lid.lower.") {
            let kind = if id.starts_with("lid.upper") { "upper" } else { "lower" };
            return Some(format!("head/eye.{s}/lid.{kind}"));
        }
        if id.starts_with("ear.") {
            return Some(format!("head/ear.{s}"));
        }
        if id.starts_with("horn.") {
            return Some(format!("head/horn.{s}"));
        }
    }
    if id.starts_with("leg") || id.starts_with("arm") {
        return Some(limb_base(id));
    }
    None
}

/// The coarsest part id of anatomy node `index`. A node the body plan does not name (a crest, a
/// mane) lives under its parent's part.
pub(crate) fn node_part_of(graph: &AnatomyGraph, index: usize) -> String {
    let mut chain: Vec<usize> = Vec::new();
    let mut at = index;
    loop {
        let n = &graph.nodes[at];
        if let Some(k) = known_part(&n.id) {
            let mut out = k;
            for &i in chain.iter().rev() {
                out = format!("{out}/{}", clean(&graph.nodes[i].id));
            }
            return out;
        }
        chain.push(at);
        match n.parent.as_deref().and_then(|p| graph.node_index(p)) {
            Some(p) if chain.len() < 8 && !chain.contains(&p) => at = p,
            _ => {
                let mut out = String::new();
                for &i in chain.iter().rev() {
                    out = if out.is_empty() { clean(&graph.nodes[i].id) } else { format!("{out}/{}", clean(&graph.nodes[i].id)) };
                }
                return out;
            }
        }
    }
}

/// Part id of every graph node, in node order.
pub(crate) fn node_parts(graph: &AnatomyGraph) -> Vec<String> {
    (0..graph.nodes.len()).map(|i| node_part_of(graph, i)).collect()
}

fn side_of_center(x: f32) -> &'static str {
    if x >= 0.0 {
        "left"
    } else {
        "right"
    }
}

/// Part id of the analytic part `name` of node `node` (`name` as in `MeshPart::name` after the
/// colon).
pub(crate) fn analytic_part(graph: &AnatomyGraph, node: usize, name: &str) -> String {
    let n = &graph.nodes[node];
    let base = node_part_of(graph, node);
    let Some(part) = n.parts.iter().find(|p| p.name == name) else { return base };
    match part.kind {
        PartKind::Eyeball => {
            if base.starts_with("head/eye.") {
                base
            } else {
                format!("head/eye.{}", side_of(name).unwrap_or_else(|| side_of_center(part.center[0])))
            }
        }
        PartKind::EyelidUpper | PartKind::EyelidLower => {
            let lid = if part.kind == PartKind::EyelidUpper { "upper" } else { "lower" };
            if base.starts_with("head/eye.") {
                if base.contains("/lid.") {
                    base
                } else {
                    format!("{base}/lid.{lid}")
                }
            } else {
                format!("head/eye.{}/lid.{lid}", side_of(&n.id).unwrap_or_else(|| side_of_center(part.center[0])))
            }
        }
        PartKind::Claw => format!("{base}/paw/{}", clean(name)),
        PartKind::Hoof => format!("{base}/paw/{}", clean(name)),
        PartKind::FootCage => match name.strip_prefix("foot_cage.") {
            Some(rest) if !rest.is_empty() => format!("{base}/paw/{}", clean(rest)),
            _ => format!("{base}/paw"),
        },
        PartKind::Tooth => {
            if name.starts_with("tooth") {
                format!("head/mouth/{}", clean(name))
            } else {
                format!("head/mouth/tooth.{}", clean(name))
            }
        }
        // A fur lobe `lobe.<site>.<k>` lies under the part of its site: `body/neck/ruff/lobe.3`.
        PartKind::Clump => match name.strip_prefix("lobe.").and_then(|r| r.rsplit_once('.')) {
            Some((site, k)) if !site.is_empty() && !k.is_empty() => format!("{base}/{}/lobe.{}", clean(site), clean(k)),
            _ => format!("{base}/{}", clean(name)),
        },
        PartKind::Loft => {
            if name == "loft" || base.contains("/ear.") || base.contains("/horn.") {
                base
            } else {
                format!("{base}/{}", clean(name))
            }
        }
    }
}

// ------------------------------------------------------------------ head

const HEAD_GROUPS: [&str; 26] = [
    "lid.upper.left",
    "lid.upper.right",
    "lid.lower.left",
    "lid.lower.right",
    "nose",
    "jaw",
    "brow.left",
    "brow.right",
    "cheek.left",
    "cheek.right",
    // The face vocabulary's finer parts.
    "canthus.inner.left",
    "canthus.inner.right",
    "canthus.outer.left",
    "canthus.outer.right",
    "nostril.left",
    "nostril.right",
    "chin",
    "lip.upper",
    "lip.lower",
    "mouth_corner.left",
    "mouth_corner.right",
    "whisker_pad.left",
    "whisker_pad.right",
    "forehead",
    "stop",
    "bridge",
];

/// The weights of the head groups that decide a head vertex's part, per vertex.
pub(crate) struct HeadWeights {
    dense: Vec<Vec<f32>>,
}

impl HeadWeights {
    pub fn new(groups: &BTreeMap<String, Vec<(u32, f32)>>, n: usize) -> HeadWeights {
        let dense = HEAD_GROUPS
            .iter()
            .map(|name| {
                let mut d = vec![0.0f32; n];
                if let Some(list) = groups.get(*name) {
                    for &(v, w) in list {
                        if let Some(x) = d.get_mut(v as usize) {
                            *x = x.max(w);
                        }
                    }
                }
                d
            })
            .collect();
        HeadWeights { dense }
    }

    fn w(&self, group: usize, v: usize) -> f32 {
        self.dense[group][v]
    }

    /// The strongest of the groups `table` (`(group index, part)`) at `v`, when it reaches `min`.
    fn pick(&self, v: usize, table: &[(usize, &'static str)], min: f32) -> Option<&'static str> {
        let mut best = ("", 0.0f32);
        for &(g, name) in table {
            let w = self.w(g, v);
            if w > best.1 {
                best = (name, w);
            }
        }
        (best.1 >= min).then_some(best.0)
    }

    /// Part of head vertex `v` with material zone `zone`.
    pub fn part(&self, zone: &str, v: usize) -> &'static str {
        const EYE: [&str; 4] = ["head/eye.left/lid.upper", "head/eye.right/lid.upper", "head/eye.left/lid.lower", "head/eye.right/lid.lower"];
        const CANTHI: [(usize, &str); 4] = [
            (10, "head/eye.left/canthus.inner"),
            (11, "head/eye.right/canthus.inner"),
            (12, "head/eye.left/canthus.outer"),
            (13, "head/eye.right/canthus.outer"),
        ];
        if zone == "neck" {
            return "body/neck";
        }
        if zone == "mouth" {
            return "head/mouth/interior";
        }
        if zone == "lips" {
            const LIPS: [(usize, &str); 4] =
                [(19, "head/mouth/corner.left"), (20, "head/mouth/corner.right"), (17, "head/mouth/lip.upper"), (18, "head/mouth/lip.lower")];
            return self.pick(v, &LIPS[..2], 0.9).or_else(|| self.pick(v, &LIPS[2..], 0.3)).unwrap_or("head/mouth");
        }
        if let Some(c) = self.pick(v, &CANTHI, 0.5) {
            return c;
        }
        let mut best = (0usize, 0.0f32);
        for (i, _) in EYE.iter().enumerate() {
            let w = self.w(i, v);
            if w > best.1 {
                best = (i, w);
            }
        }
        if best.1 >= 0.3 || (zone == "eyelid" && best.1 > 0.0) {
            return EYE[best.0];
        }
        if zone == "nose" || self.w(4, v) >= 0.5 {
            return self.pick(v, &[(14, "head/nose/nostril.left"), (15, "head/nose/nostril.right")], 0.5).unwrap_or("head/nose");
        }
        if self.w(5, v) >= 0.5 {
            return if self.w(16, v) >= 0.5 { "head/chin" } else { "head/jaw" };
        }
        const SIDED: [(&str, usize); 4] = [("head/brow.left", 6), ("head/brow.right", 7), ("head/cheek.left", 8), ("head/cheek.right", 9)];
        let mut sb = ("", 0.0f32);
        for (name, g) in SIDED {
            let w = self.w(g, v);
            if w > sb.1 {
                sb = (name, w);
            }
        }
        if sb.1 >= 0.3 {
            return sb.0;
        }
        const FACE: [(usize, &str); 5] =
            [(21, "head/muzzle/whisker_pad.left"), (22, "head/muzzle/whisker_pad.right"), (23, "head/forehead"), (24, "head/stop"), (25, "head/muzzle/bridge")];
        if let Some(f) = self.pick(v, &FACE, 0.5) {
            return f;
        }
        if zone == "muzzle" {
            return "head/muzzle";
        }
        "head/skull"
    }
}

/// Every id the head cage can produce.
pub(crate) fn head_ids() -> Vec<String> {
    let mut v: Vec<String> = [
        "head/skull",
        "head/forehead",
        "head/stop",
        "head/muzzle",
        "head/muzzle/bridge",
        "head/nose",
        "head/jaw",
        "head/chin",
        "head/mouth",
        "head/mouth/interior",
        "head/mouth/lip.upper",
        "head/mouth/lip.lower",
        "body/neck",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    for side in ["left", "right"] {
        v.push(format!("head/brow.{side}"));
        v.push(format!("head/cheek.{side}"));
        v.push(format!("head/eye.{side}/lid.upper"));
        v.push(format!("head/eye.{side}/lid.lower"));
        v.push(format!("head/eye.{side}/canthus.inner"));
        v.push(format!("head/eye.{side}/canthus.outer"));
        v.push(format!("head/muzzle/whisker_pad.{side}"));
        v.push(format!("head/nose/nostril.{side}"));
        v.push(format!("head/mouth/corner.{side}"));
    }
    v
}

// ------------------------------------------------------------------ ears

/// The ear sub-part (docs/face-vocabulary.md section 6) of a point `p` of the ear loft of node
/// `node`: along the ear's bones from the root, `root` (the first 8 %), `base` (the first bone,
/// up to the fold), `tip` (the last 15 %), else `leather`, or `rim` where the point lies near the
/// flap's edge (beyond 85 % of the local half width from the bones).
pub(crate) fn ear_part(graph: &AnatomyGraph, node: usize, p: glam::Vec3) -> Option<&'static str> {
    let n = graph.nodes.get(node)?;
    if n.kind != thrum_gen_core::StructureKind::Ear || n.segments.is_empty() {
        return None;
    }
    let v3 = glam::Vec3::from_array;
    let lens: Vec<f32> = n.segments.iter().map(|s| (v3(s.end) - v3(s.start)).length()).collect();
    let total: f32 = lens.iter().sum::<f32>().max(1e-6);
    let (mut best, mut arc, mut acc) = (f32::MAX, 0.0f32, 0.0f32);
    let mut half = 0.0f32;
    for (s, l) in n.segments.iter().zip(&lens) {
        let (a, b) = (v3(s.start), v3(s.end));
        let ab = b - a;
        let t = if *l > 1e-9 { ((p - a).dot(ab) / (l * l)).clamp(0.0, 1.0) } else { 0.0 };
        let d = (a + ab * t - p).length();
        if d < best {
            best = d;
            arc = acc + t * l;
            half = s.radii_start[0] + (s.radii_end[0] - s.radii_start[0]) * t;
        }
        acc += l;
    }
    let u = arc / total;
    let fold = lens[0] / total;
    Some(if u < 0.08 {
        "root"
    } else if best > 0.85 * half {
        "rim"
    } else if u > 0.85 {
        "tip"
    } else if u <= fold {
        "base"
    } else {
        "leather"
    })
}

// ------------------------------------------------------------------ body chains

/// Parts along one chain of the body cage, by arc parameter.
pub(crate) struct ChainParts {
    /// `(upper arc limit, part)` in arc order; the last entry has no limit.
    entries: Vec<(f32, String)>,
}

fn find_station(ch: &Chain, names: &[&str]) -> Option<f32> {
    names.iter().find_map(|n| ch.stations.iter().find(|(k, _)| k == n).map(|(_, s)| *s))
}

impl ChainParts {
    /// The plan of chain `index`. A right-hand chain takes its mirror's plan with the side swapped,
    /// so mirrored vertices get mirrored labels by construction.
    pub fn new(graph: &AnatomyGraph, chains: &[Chain], index: usize) -> ChainParts {
        let ch = &chains[index];
        if ch.side < 0 && ch.mirror != index && chains[ch.mirror].side > 0 {
            let mut plan = ChainParts::new(graph, chains, ch.mirror);
            for e in &mut plan.entries {
                e.1 = e.1.replace(".left", ".right");
            }
            return plan;
        }
        let len = ch.tube.length;
        let entries = match ch.kind {
            ChainKind::Trunk => {
                // The neck starts at its base station, or where its first bone starts.
                let neck_node = ch.nodes.iter().copied().find(|&n| graph.nodes[n].kind == thrum_gen_core::StructureKind::Neck);
                let neck_start = find_station(ch, &["neck_base"])
                    .or_else(|| neck_node.and_then(|n| graph.nodes[n].segments.first()).map(|s| ch.tube.closest_s(glam::Vec3::from_array(s.start))))
                    .unwrap_or(f32::INFINITY);
                let mut st: Vec<(f32, &str)> = ch
                    .stations
                    .iter()
                    .filter_map(|(name, s)| {
                        let part = match name.as_str() {
                            "rump" | "haunch" | "pelvis" => "body/trunk/pelvis",
                            "waist" | "belly" => "body/trunk/waist",
                            "ribcage" | "chest" | "withers" | "shoulders" => "body/trunk/ribcage",
                            _ => return None,
                        };
                        (*s < neck_start).then_some((*s, part))
                    })
                    .collect();
                st.sort_by(|a, b| a.0.total_cmp(&b.0));
                let span = if neck_start.is_finite() { neck_start } else { len };
                let mut e: Vec<(f32, String)> = Vec::new();
                if st.is_empty() {
                    e.push((0.3 * span, "body/trunk/pelvis".to_string()));
                    e.push((0.55 * span, "body/trunk/waist".to_string()));
                    e.push((span, "body/trunk/ribcage".to_string()));
                } else {
                    for i in 0..st.len() {
                        let limit = if i + 1 < st.len() { 0.5 * (st[i].0 + st[i + 1].0) } else { span };
                        e.push((limit.min(span), st[i].1.to_string()));
                    }
                }
                if neck_start.is_finite() {
                    e.push((f32::INFINITY, "body/neck".to_string()));
                } else if let Some(last) = e.last_mut() {
                    last.0 = f32::INFINITY;
                }
                e
            }
            ChainKind::Tail => {
                vec![(len / 3.0, "tail/root".to_string()), (0.8 * len, "tail".to_string()), (f32::INFINITY, "tail/tip".to_string())]
            }
            ChainKind::Limb => {
                let base = limb_base(&ch.id);
                let hind = base.starts_with("limb.hind") || base.starts_with("limb.leg");
                let (a, b, c) = if hind { ("hip", "knee", "ankle") } else { ("shoulder", "elbow", "wrist") };
                // The limb is meshed from `ends[0]` to `ends[1]`: the intervals live on that range, with
                // the stations pulled inside it so that every part exists.
                let (a0, b0) = (ch.ends[0], ch.ends[1].max(ch.ends[0] + 1.0e-4));
                let span = b0 - a0;
                let mid = find_station(ch, &["elbow", "knee"]).unwrap_or(a0 + 0.45 * span).clamp(a0 + 0.3 * span, a0 + 0.7 * span);
                let end = find_station(ch, &["wrist", "hock", "ankle"]).unwrap_or(a0 + 0.85 * span).clamp(mid + 0.2 * span, a0 + 0.95 * span);
                let w = 0.06 * span;
                let lim = [a0 + 0.12 * span, mid - w, mid + w, end - w];
                vec![
                    (lim[0], format!("{base}/{a}")),
                    (lim[1], format!("{base}/upper")),
                    (lim[2], format!("{base}/{b}")),
                    (lim[3], format!("{base}/lower")),
                    (f32::INFINITY, format!("{base}/{c}")),
                ]
            }
        };
        ChainParts { entries }
    }

    pub fn part(&self, arc: f32) -> &str {
        for (limit, id) in &self.entries {
            if arc <= *limit {
                return id;
            }
        }
        &self.entries[self.entries.len() - 1].1
    }

    /// The part at the chain's root (where a junction bridge sits).
    pub fn root(&self) -> &str {
        &self.entries[0].1
    }

    pub fn ids(&self) -> impl Iterator<Item = &String> {
        self.entries.iter().map(|e| &e.1)
    }
}
