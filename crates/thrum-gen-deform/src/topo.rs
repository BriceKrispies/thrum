//! The welded graph (section 5.0): vertices bit-equal in bind position are one node. Nodes are
//! numbered in lexicographic bind-position order, so visiting nodes, neighbours and triangles by
//! index is visiting them in that order and never depends on vertex numbering.

use crate::linalg::{lex_cmp, tri_cross, v3};
use glam::Vec3;

pub(crate) struct Topology {
    /// Vertex to node.
    pub node_of: Vec<u32>,
    /// Node to its lowest-index vertex.
    pub rep: Vec<u32>,
    vstart: Vec<u32>,
    verts: Vec<u32>,
    /// Bind position of each node.
    pub pos: Vec<Vec3>,
    astart: Vec<u32>,
    adj: Vec<u32>,
    /// Non-degenerate triangles over nodes, each rotated to start at its smallest node (winding
    /// kept), sorted by node triple.
    pub tris: Vec<[u32; 3]>,
    /// The same triangles over the original vertices, unrotated.
    pub tri_v: Vec<[u32; 3]>,
    tstart: Vec<u32>,
    tlist: Vec<u32>,
}

impl Topology {
    pub fn new(positions: &[[f32; 3]], indices: &[u32]) -> Topology {
        let nv = positions.len();
        let mut order: Vec<u32> = (0..nv as u32).collect();
        order.sort_by(|&a, &b| lex_cmp(v3(positions[a as usize]), v3(positions[b as usize])).then(a.cmp(&b)));
        let bits = |i: u32| positions[i as usize].map(f32::to_bits);
        let mut node_of = vec![0u32; nv];
        let mut rep = Vec::new();
        let mut pos = Vec::new();
        let mut vstart = vec![0u32];
        let mut verts = Vec::with_capacity(nv);
        for (k, &v) in order.iter().enumerate() {
            if k == 0 || bits(order[k - 1]) != bits(v) {
                if k > 0 {
                    vstart.push(verts.len() as u32);
                }
                rep.push(v);
                pos.push(v3(positions[v as usize]));
            }
            node_of[v as usize] = (rep.len() - 1) as u32;
            verts.push(v);
        }
        vstart.push(verts.len() as u32);
        if nv == 0 {
            vstart = vec![0];
        }
        // Vertices of one node are pushed in ascending index order (the sort breaks ties by
        // index), so `rep` is the lowest index.
        let nn = rep.len();

        let mut tri_pairs: Vec<([u32; 3], [u32; 3])> = Vec::with_capacity(indices.len() / 3);
        for t in indices.chunks_exact(3) {
            if t.iter().any(|&i| i as usize >= nv) {
                continue;
            }
            let n = [node_of[t[0] as usize], node_of[t[1] as usize], node_of[t[2] as usize]];
            if n[0] == n[1] || n[1] == n[2] || n[0] == n[2] {
                continue;
            }
            let r = if n[0] <= n[1] && n[0] <= n[2] {
                n
            } else if n[1] <= n[2] {
                [n[1], n[2], n[0]]
            } else {
                [n[2], n[0], n[1]]
            };
            tri_pairs.push((r, [t[0], t[1], t[2]]));
        }
        tri_pairs.sort();
        let tris: Vec<[u32; 3]> = tri_pairs.iter().map(|p| p.0).collect();
        let tri_v: Vec<[u32; 3]> = tri_pairs.iter().map(|p| p.1).collect();

        let mut edges: Vec<(u32, u32)> = Vec::with_capacity(tris.len() * 6);
        for t in &tris {
            for (a, b) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
                edges.push((a, b));
                edges.push((b, a));
            }
        }
        edges.sort_unstable();
        edges.dedup();
        let mut astart = vec![0u32; nn + 1];
        for &(a, _) in &edges {
            astart[a as usize + 1] += 1;
        }
        for i in 0..nn {
            astart[i + 1] += astart[i];
        }
        let adj: Vec<u32> = edges.iter().map(|e| e.1).collect();

        let mut tstart = vec![0u32; nn + 1];
        for t in &tris {
            for &n in t {
                tstart[n as usize + 1] += 1;
            }
        }
        for i in 0..nn {
            tstart[i + 1] += tstart[i];
        }
        let mut fill = tstart.clone();
        let mut tlist = vec![0u32; tstart[nn] as usize];
        for (ti, t) in tris.iter().enumerate() {
            for &n in t {
                tlist[fill[n as usize] as usize] = ti as u32;
                fill[n as usize] += 1;
            }
        }
        Topology { node_of, rep, vstart, verts, pos, astart, adj, tris, tri_v, tstart, tlist }
    }

    pub fn node_count(&self) -> usize {
        self.rep.len()
    }
    /// Neighbouring nodes in ascending (lexicographic) order.
    pub fn neighbours(&self, n: usize) -> &[u32] {
        &self.adj[self.astart[n] as usize..self.astart[n + 1] as usize]
    }
    /// The vertices of a node, ascending.
    pub fn verts(&self, n: usize) -> &[u32] {
        &self.verts[self.vstart[n] as usize..self.vstart[n + 1] as usize]
    }
    /// Triangles incident on a node.
    pub fn node_tris(&self, n: usize) -> &[u32] {
        &self.tlist[self.tstart[n] as usize..self.tstart[n + 1] as usize]
    }
    /// Node positions taken from per-vertex positions (each node reads its lowest vertex).
    pub fn node_positions(&self, vpos: &[Vec3]) -> Vec<Vec3> {
        self.rep.iter().map(|&v| vpos[v as usize]).collect()
    }
    /// Area-weighted vertex normal of node `n` over node positions `p` (unnormalised).
    pub fn area_normal(&self, n: usize, p: &[Vec3]) -> Vec3 {
        let mut acc = Vec3::ZERO;
        for &t in self.node_tris(n) {
            let [a, b, c] = self.tris[t as usize];
            acc += tri_cross(p[a as usize], p[b as usize], p[c as usize]);
        }
        acc
    }
    /// A third of the incident triangle areas of every node, in `f64`.
    pub fn node_areas(&self, p: &[Vec3]) -> Vec<f64> {
        let mut out = vec![0.0f64; self.node_count()];
        for t in &self.tris {
            let a = tri_cross(p[t[0] as usize], p[t[1] as usize], p[t[2] as usize]).length() as f64 * 0.5 / 3.0;
            for &n in t {
                out[n as usize] += a;
            }
        }
        out
    }
    /// Nodes within `rings` edges of any seed node.
    pub fn grow(&self, seeds: &[u32], rings: usize) -> Vec<u32> {
        let mut dist = vec![u32::MAX; self.node_count()];
        let mut frontier: Vec<u32> = Vec::new();
        for &s in seeds {
            if dist[s as usize] == u32::MAX {
                dist[s as usize] = 0;
                frontier.push(s);
            }
        }
        for r in 1..=rings as u32 {
            let mut next = Vec::new();
            for &n in &frontier {
                for &k in self.neighbours(n as usize) {
                    if dist[k as usize] == u32::MAX {
                        dist[k as usize] = r;
                        next.push(k);
                    }
                }
            }
            frontier = next;
        }
        (0..self.node_count() as u32).filter(|&n| dist[n as usize] != u32::MAX).collect()
    }
}
