"""The parts file the web pages read: meshes bound to a rig, as the renderer takes them.

Needs only numpy, so that Blender's own Python can use it too.
"""
import json, struct
import numpy as np

VERTEX = np.dtype([("pos", "<f4", 3), ("normal", "<f4", 3), ("color", "<f4", 4), ("weights", "<f4", 4), ("aux", "<f4", 4), ("joints", "<u2", 4), ("kind", "<u4"), ("uv", "<f4", 2), ("tangent", "<f4", 4)])
assert VERTEX.itemsize == 108


def tangents(m):
    a, b, c = (m["t"][:, k] for k in range(3))
    e1, e2 = m["p"][b] - m["p"][a], m["p"][c] - m["p"][a]
    d1, d2 = m["uv"][b] - m["uv"][a], m["uv"][c] - m["uv"][a]
    r = d1[:, 0] * d2[:, 1] - d2[:, 0] * d1[:, 1]
    r = np.where(np.abs(r) < 1e-12, 1e-12, r)[:, None]
    T, B = (e1 * d2[:, 1:] - e2 * d1[:, 1:]) / r, (e2 * d1[:, :1] - e1 * d2[:, :1]) / r
    t, s = np.zeros_like(m["p"]), np.zeros_like(m["p"])
    for k in (a, b, c):
        np.add.at(t, k, T)
        np.add.at(s, k, B)
    n = m["n"]
    t -= n * (t * n).sum(1, keepdims=True)
    l = np.linalg.norm(t, axis=1, keepdims=True)
    t = np.where(l > 1e-9, t / np.maximum(l, 1e-9), np.cross(n, [0, 0, 1.0]) + 1e-6)
    # glTF's V runs down the image, so the bitangent of the map points against it.
    return np.c_[t, np.where((np.cross(n, t) * s).sum(1) < 0, 1.0, -1.0) * -1]


def two_sided(m):
    """Cloth seen from both sides: the renderer draws front faces only, so add the backs."""
    k = len(m["p"])
    o = {q: np.concatenate([m[q], m[q]]) for q in ("p", "uv", "j", "w")}
    return o | {"n": np.concatenate([m["n"], -m["n"]]), "t": np.concatenate([m["t"], m["t"][:, ::-1] + k])}


def vertices(m):
    a = np.zeros(len(m["p"]), VERTEX)
    a["pos"], a["normal"], a["color"], a["weights"], a["joints"], a["uv"], a["tangent"] = m["p"], m["n"], [1, 1, 1, .8], m["w"], m["j"], m["uv"], tangents(m)
    return a


def pack(parts, bones, covers=()):
    """One file: what is in it, then all vertices, triangles and covers. A part has an `id`, a
    `material`, `v` (vertices as above) and `t` (triangles), or a `mesh` to make them from."""
    vb, ib, cb, index, v0, i0 = [], [], [], [], 0, 0
    for p in parts:
        a = p["v"] if "v" in p else vertices(p["mesh"])
        t = (p["t"] if "t" in p else p["mesh"]["t"]).ravel()
        index.append({"id": p["id"], "material": p["material"], "vertices": [v0, len(a)], "indices": [i0, len(t)], "cover": "cover" in p, "lined": p.get("lined", False)})
        v0, i0 = v0 + len(a), i0 + len(t)
        vb.append(a.tobytes()); ib.append(t.astype("<u4").tobytes())
        if "cover" in p:
            cb.append(p["cover"].astype("<u4").tobytes())
    header = json.dumps({"bones": bones, "covers": list(covers), "parts": index, "vertices": v0, "indices": i0}).encode()
    header += b" " * (-len(header) % 4)
    return struct.pack("<I", len(header)) + header + b"".join(vb) + b"".join(ib) + b"".join(cb)


def unpack(blob):
    """The parts of a file, its bones and its covers."""
    n = struct.unpack("<I", blob[:4])[0]
    head = json.loads(blob[4:4 + n])
    v = np.frombuffer(blob, VERTEX, head["vertices"], 4 + n)
    i = np.frombuffer(blob, "<u4", head["indices"], 4 + n + v.nbytes)
    at, out = 4 + n + v.nbytes + i.nbytes, []
    for p in head["parts"]:
        (v0, vn), (i0, m) = p["vertices"], p["indices"]
        o = {"id": p["id"], "material": p["material"], "lined": p["lined"], "v": v[v0:v0 + vn], "t": i[i0:i0 + m].reshape(-1, 3)}
        if p["cover"]:
            o["cover"] = np.frombuffer(blob, "<u4", vn, at)
            at += vn * 4
        out.append(o)
    return out, head["bones"], head["covers"]
