//! Surface topology and defects of a triangle set, and a ray caster over it, for evaluation code
//! that works on any subset of a mesh (a head's skin, a whole figure, a test fixture).
//!
//! Vertices are welded by exact position first, so a UV seam (two vertices at one point) does not
//! read as a boundary or a crease. Everything is deterministic: welds and edges are kept in ordered
//! maps, components are numbered by their lowest face.
//!
//! | Quantity | Definition |
//! |---|---|
//! | degenerate face | a face with an edge shorter than `1e-9` of the set's diagonal, or area below `1e-12` of the diagonal squared |
//! | sliver | radius ratio `4 sqrt(3) A / (l0^2 + l1^2 + l2^2)` below [`super::SLIVER_QUALITY`] (and not degenerate) |
//! | boundary edge | an edge of exactly one face; boundary loops are the connected chains of boundary edges |
//! | non-manifold edge | an edge of three or more faces |
//! | non-manifold vertex | a vertex whose faces split into more than one edge-connected fan |
//! | inconsistent winding | a manifold edge both of whose faces run it in the same direction (a flipped face) |
//! | component | faces connected through shared (welded) edges |
//! | dihedral | angle between the normals of an edge's two faces, degrees (0 flat, 180 a fold back) |

use super::grid::TriGrid;
use glam::DVec3;
use std::collections::BTreeMap;

/// Welded topology of a triangle set.
#[derive(Clone, Debug)]
pub struct Topology {
    /// Welded vertex of every input vertex index that a face uses (`u32::MAX` for unused ones).
    pub weld: Vec<u32>,
    /// Position of each welded vertex.
    pub points: Vec<[f64; 3]>,
    /// Faces over welded vertices, in input order.
    pub faces: Vec<[u32; 3]>,
    /// Every edge `(a, b)` with `a < b`: the faces using it, in face order, and for each whether it
    /// runs the edge from `a` to `b`.
    pub edges: BTreeMap<(u32, u32), Vec<(u32, bool)>>,
}

/// Defect counts of a triangle set.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Defects {
    pub faces: usize,
    pub vertices: usize,
    pub degenerate_faces: usize,
    pub sliver_faces: usize,
    pub boundary_edges: usize,
    pub boundary_loops: usize,
    pub non_manifold_edges: usize,
    pub non_manifold_vertices: usize,
    pub inconsistent_winding: usize,
    pub components: usize,
}

fn d3(p: [f64; 3]) -> DVec3 {
    DVec3::new(p[0], p[1], p[2])
}

impl Topology {
    /// Welds `positions` used by `triangles` by exact position and builds the edge map.
    pub fn new(positions: &[[f64; 3]], triangles: &[[u32; 3]]) -> Topology {
        let mut weld = vec![u32::MAX; positions.len()];
        let mut by_pos: BTreeMap<[u64; 3], u32> = BTreeMap::new();
        let mut points = Vec::new();
        let mut faces = Vec::with_capacity(triangles.len());
        for t in triangles {
            let mut f = [0u32; 3];
            for (k, &v) in t.iter().enumerate() {
                let v = v as usize;
                if weld[v] == u32::MAX {
                    let p = positions[v];
                    let key = [p[0].to_bits(), p[1].to_bits(), p[2].to_bits()];
                    let next = points.len() as u32;
                    let id = *by_pos.entry(key).or_insert(next);
                    if id == next {
                        points.push(p);
                    }
                    weld[v] = id;
                }
                f[k] = weld[v];
            }
            faces.push(f);
        }
        let mut edges: BTreeMap<(u32, u32), Vec<(u32, bool)>> = BTreeMap::new();
        for (fi, f) in faces.iter().enumerate() {
            for (i, j) in [(0, 1), (1, 2), (2, 0)] {
                let (a, b) = (f[i], f[j]);
                if a == b {
                    continue;
                }
                edges.entry((a.min(b), a.max(b))).or_default().push((fi as u32, a < b));
            }
        }
        Topology { weld, points, faces, edges }
    }

    /// Unit normal of a face (zero for a degenerate one).
    pub fn normal(&self, f: usize) -> [f64; 3] {
        let [a, b, c] = self.faces[f].map(|v| d3(self.points[v as usize]));
        let n = (b - a).cross(c - a);
        let l = n.length();
        if l > 0.0 {
            (n / l).to_array()
        } else {
            [0.0; 3]
        }
    }

    pub fn area(&self, f: usize) -> f64 {
        let [a, b, c] = self.faces[f].map(|v| d3(self.points[v as usize]));
        0.5 * (b - a).cross(c - a).length()
    }

    /// Diagonal of the welded points' bounding box.
    pub fn diagonal(&self) -> f64 {
        let (mut lo, mut hi) = (DVec3::splat(f64::INFINITY), DVec3::splat(f64::NEG_INFINITY));
        for p in &self.points {
            lo = lo.min(d3(*p));
            hi = hi.max(d3(*p));
        }
        if self.points.is_empty() {
            0.0
        } else {
            (hi - lo).length()
        }
    }

    /// Dihedral angle of an edge of exactly two faces, degrees; `None` otherwise.
    pub fn dihedral(&self, edge: (u32, u32)) -> Option<f64> {
        let fs = self.edges.get(&edge)?;
        if fs.len() != 2 {
            return None;
        }
        let (n0, n1) = (d3(self.normal(fs[0].0 as usize)), d3(self.normal(fs[1].0 as usize)));
        if n0.length_squared() == 0.0 || n1.length_squared() == 0.0 {
            return None;
        }
        // Faces of a consistently wound pair run the shared edge in opposite directions; a pair
        // that runs it the same way has one normal flipped, so compare against the flipped one.
        let s = if fs[0].1 == fs[1].1 { -1.0 } else { 1.0 };
        Some(n0.dot(n1 * s).clamp(-1.0, 1.0).acos().to_degrees())
    }

    /// Face components through shared manifold or non-manifold edges: the component of each face.
    pub fn components(&self) -> (Vec<u32>, usize) {
        let n = self.faces.len();
        let mut parent: Vec<u32> = (0..n as u32).collect();
        fn find(p: &mut [u32], mut x: u32) -> u32 {
            while p[x as usize] != x {
                p[x as usize] = p[p[x as usize] as usize];
                x = p[x as usize];
            }
            x
        }
        for fs in self.edges.values() {
            for w in fs.windows(2) {
                let (a, b) = (find(&mut parent, w[0].0), find(&mut parent, w[1].0));
                if a != b {
                    let (lo, hi) = (a.min(b), a.max(b));
                    parent[hi as usize] = lo;
                }
            }
        }
        let mut ids: BTreeMap<u32, u32> = BTreeMap::new();
        let mut comp = vec![0u32; n];
        for f in 0..n {
            let r = find(&mut parent, f as u32);
            let next = ids.len() as u32;
            comp[f] = *ids.entry(r).or_insert(next);
        }
        (comp, ids.len())
    }

    /// Boundary edges (one face) chained into loops: the number of chains.
    fn boundary_loops(&self) -> (usize, usize) {
        let boundary: Vec<(u32, u32)> = self.edges.iter().filter(|(_, f)| f.len() == 1).map(|(e, _)| *e).collect();
        let mut parent: BTreeMap<u32, u32> = BTreeMap::new();
        fn find(p: &mut BTreeMap<u32, u32>, x: u32) -> u32 {
            let mut r = x;
            while let Some(&q) = p.get(&r) {
                if q == r {
                    break;
                }
                r = q;
            }
            r
        }
        for &(a, b) in &boundary {
            parent.entry(a).or_insert(a);
            parent.entry(b).or_insert(b);
            let (ra, rb) = (find(&mut parent, a), find(&mut parent, b));
            if ra != rb {
                parent.insert(ra.max(rb), ra.min(rb));
            }
        }
        let roots: std::collections::BTreeSet<u32> = parent.keys().copied().collect::<Vec<_>>().into_iter().map(|v| find(&mut parent, v)).collect();
        (boundary.len(), roots.len())
    }

    /// Defect counts (see the module table).
    pub fn defects(&self) -> Defects {
        let diag = self.diagonal().max(1e-12);
        let mut d = Defects { faces: self.faces.len(), vertices: self.points.len(), ..Default::default() };
        for (f, face) in self.faces.iter().enumerate() {
            let [a, b, c] = face.map(|v| d3(self.points[v as usize]));
            let l = [(b - a).length(), (c - b).length(), (a - c).length()];
            let area = self.area(f);
            if l.iter().any(|x| *x < 1e-9 * diag) || area < 1e-12 * diag * diag || face[0] == face[1] || face[1] == face[2] || face[0] == face[2] {
                d.degenerate_faces += 1;
                continue;
            }
            let q = 4.0 * 3f64.sqrt() * area / (l[0] * l[0] + l[1] * l[1] + l[2] * l[2]);
            if q < super::SLIVER_QUALITY {
                d.sliver_faces += 1;
            }
        }
        for fs in self.edges.values() {
            match fs.len() {
                1 => {}
                2 => {
                    if fs[0].1 == fs[1].1 {
                        d.inconsistent_winding += 1;
                    }
                }
                _ => d.non_manifold_edges += 1,
            }
        }
        let (be, bl) = self.boundary_loops();
        d.boundary_edges = be;
        d.boundary_loops = bl;
        // Non-manifold vertices: faces round a vertex connected through edges at that vertex.
        let mut around: Vec<Vec<u32>> = vec![Vec::new(); self.points.len()];
        for (f, face) in self.faces.iter().enumerate() {
            for &v in face {
                if !around[v as usize].contains(&(f as u32)) {
                    around[v as usize].push(f as u32);
                }
            }
        }
        for (v, fs) in around.iter().enumerate() {
            if fs.len() < 2 {
                continue;
            }
            let v = v as u32;
            let mut parent: Vec<usize> = (0..fs.len()).collect();
            fn find(p: &mut [usize], mut x: usize) -> usize {
                while p[x] != x {
                    p[x] = p[p[x]];
                    x = p[x];
                }
                x
            }
            for i in 0..fs.len() {
                for j in i + 1..fs.len() {
                    let (fi, fj) = (self.faces[fs[i] as usize], self.faces[fs[j] as usize]);
                    let shares = fi.iter().any(|&a| a != v && fj.contains(&a));
                    if shares {
                        let (a, b) = (find(&mut parent, i), find(&mut parent, j));
                        parent[a.max(b)] = a.min(b);
                    }
                }
            }
            let groups = (0..fs.len()).filter(|&i| find(&mut parent, i) == i).count();
            if groups > 1 {
                d.non_manifold_vertices += 1;
            }
        }
        d.components = self.components().1;
        d
    }

    /// Median edge length.
    pub fn median_edge(&self) -> f64 {
        let mut l: Vec<f64> = self.edges.keys().map(|&(a, b)| (d3(self.points[a as usize]) - d3(self.points[b as usize])).length()).collect();
        if l.is_empty() {
            return 0.0;
        }
        l.sort_by(f64::total_cmp);
        l[l.len() / 2]
    }
}

/// First-hit ray casts against a triangle set (a uniform grid; deterministic).
pub struct RayCaster {
    grid: TriGrid,
}

impl RayCaster {
    pub fn new(positions: &[[f64; 3]], triangles: &[[u32; 3]]) -> RayCaster {
        let tris = triangles.iter().map(|t| t.map(|v| d3(positions[v as usize]))).collect();
        RayCaster { grid: TriGrid::new(tris) }
    }

    pub fn is_empty(&self) -> bool {
        self.grid.tris.is_empty()
    }

    /// The nearest hit of `o + t d` with `0 < t <= max_t` (`d` need not be unit; `t` is in its
    /// units): `(t, index of the triangle in the input list)`.
    pub fn first_hit(&self, o: [f64; 3], d: [f64; 3], max_t: f64) -> Option<(f64, usize)> {
        self.grid.ray(d3(o), d3(d), max_t, |_| true).map(|(t, i)| (t, i as usize))
    }

    /// Distance from `p` to the nearest triangle within `max_d`, and that point.
    pub fn nearest(&self, p: [f64; 3], max_d: f64) -> Option<(f64, [f64; 3])> {
        self.grid.nearest(d3(p), max_d).map(|(d, _, q)| (d, q.to_array()))
    }
}
