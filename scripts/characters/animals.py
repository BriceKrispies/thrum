"""Gather downloaded animals for the page about them (www/animals.html).

    python scripts/characters/animals.py DOWNLOADS      writes out/animals

All by Quaternius and CC0: the Ultimate Animated Animal Pack (from poly.pizza, one GLB each) and the
Animated Dinosaur Pack (FBX, turned into GLB by Blender).
"""
import json, re, struct, sys, tempfile
from pathlib import Path
import numpy as np

sys.path.insert(0, str(Path(__file__).resolve().parent))
from kit import ROOT, run
from prepare import Rig, quat, unscaled

OUT = ROOT / "out" / "animals"
# How tall each stands, to the top of its head or horns (m).
ANIMALS = {"Wolf": 1.1, "Fox": .62, "Husky": .85, "Shiba": .6, "Deer": 1.5, "Bull": 1.6, "Horse": 2.0, "Donkey": 1.5, "Alpaca": 1.7}
# These no bigger than a horse: they are to keep people company.
DINOSAURS = {"Velociraptor": .95, "Trex": 1.9, "Triceratops": 1.45, "Stegosaurus": 1.6, "Parasaurolophus": 1.5, "Apatosaurus": 1.35}
LABEL = {"Shiba": "Shiba dog", "Trex": "T. rex"}
# What to look for in the names of its clips, the best first.
MOVES = {"stand": ["^idle$", "idle"], "walk": ["walk"], "run": ["gallop$", "run"], "jump": ["gallop_jump", "jump"], "attack": ["attack_headbutt", "attack"], "eat": ["eating"], "die": ["death"]}

# What each colour of an animal is on. The numbers are those of `Role` in crates/thrum-beast/src/coat.rs.
ROLES = ["main", "light", "dark", "hoof", "horn", "nose", "eye", "white", "mouth"]
CALLED = [("eye.*white", "white"), ("eye_lighter", "light"), ("eye", "eye"), ("main_light", "light"), ("main_dark|hair|grey", "dark"), ("main", "main"), ("hoo?ves", "hoof"), ("horn", "horn"), ("muzzle|nose|black", "nose")]
BY_ANIMAL = {
    "Husky": {"Material": "main", "Material.001": "light", "Material.006": "nose", "Material.003": "white", "Material.002": "eye"},
    "Velociraptor": {"Brown": "main", "LightBrown": "light", "Black": "hoof"},
    "Trex": {"Green": "main", "LightGreen": "light", "Black": "hoof", "Red": "mouth", "LightYellow": "white"},
    "Triceratops": {"Purple": "main", "LightBrown": "light", "Brown": "horn"},
    "Stegosaurus": {"DarkBrown": "main", "LightBrown": "light", "Brown": "horn"},
    "Parasaurolophus": {"Green": "main", "LightYellow": "light", "LightGreen": "hoof", "Red": "horn"},
    "Apatosaurus": {"Brown": "main", "Material": "light"},
}
FPS = 30


def role(animal, material):
    return BY_ANIMAL.get(animal, {}).get(material) or next(r for want, r in CALLED if re.match(want, material, re.I))


def bake(path, height, wanted):
    """An animal in metres on clean bones: positions, colours and clips as arrays. The files have scaled
    armatures, which skinning here does not take, so all of it is worked out in the world and set down anew."""
    r = Rig(path)
    J = r.J
    skin = J["skins"][next(n["skin"] for n in r.nodes if "skin" in n)]
    joints = [q for q in r.order if q in set(skin["joints"]) and not r.nodes[q].get("name", "").endswith("_end")]
    jx = {q: k + 1 for k, q in enumerate(joints)}  # 0 is a root of our own, on the ground

    def holder(q):
        while q is not None and q not in jx:
            q = r.parent.get(q)
        return jx.get(q, 0)

    ib = r.g.acc(skin["inverseBindMatrices"]).reshape(-1, 4, 4).transpose(0, 2, 1)
    prims = []
    for n in r.nodes:
        for prim in J["meshes"][n["mesh"]]["primitives"] if "mesh" in n and "skin" in n else []:
            at = prim["attributes"]
            j, w = r.g.acc(at["JOINTS_0"]).astype(int), r.g.acc(at["WEIGHTS_0"])
            m = J["materials"][prim["material"]]
            prims.append({"p": r.g.acc(at["POSITION"]), "n": r.g.acc(at["NORMAL"]), "j": j, "w": w / np.maximum(w.sum(1, keepdims=True), 1e-9),
                          "t": r.g.acc(prim["indices"]).astype(int).reshape(-1, 3), "material": m["name"], "color": m.get("pbrMetallicRoughness", {}).get("baseColorFactor", [1, 1, 1, 1])[:3]})

    def skinned(world, what="p"):
        M = np.stack([world[q] @ b for q, b in zip(skin["joints"], ib)])
        out = []
        for m in prims:
            k = np.einsum("nk,nkab->nab", m["w"], M[m["j"]])
            v = np.einsum("nab,nb->na", k[:, :3, :3], m[what]) + (k[:, :3, 3] if what == "p" else 0)
            out.append(v if what == "p" else v / np.maximum(np.linalg.norm(v, axis=1, keepdims=True), 1e-9))
        return out

    clips = {}
    for a in J.get("animations", []):
        if a["name"] in wanted:
            clips.setdefault(a["name"], r.clip(a["name"]))
    stand = clips[wanted[0]][0]
    # Its size and place as it stands, for some rest in a pose of their own.
    v = np.concatenate(skinned(stand))
    k = height / (v[:, 1].max() - v[:, 1].min())
    floor = np.array([0, v[:, 1].min(), 0])
    rest = r.rest
    P, N = skinned(rest), skinned(rest, "n")

    def rigid(world):
        o = np.tile(np.eye(4), (len(joints) + 1, 1, 1))
        for q, i in jx.items():
            o[i, :3, :3], o[i, :3, 3] = unscaled(world[q]), (world[q][:3, 3] - floor) * k
        return o

    R0 = rigid(rest)
    inv = np.linalg.inv(R0)
    up = np.array([holder(q) for q in skin["joints"]])
    for m, p, n in zip(prims, P, N):
        m |= {"P": (p - floor) * k, "N": n, "J": up[m["j"]]}
    parents = [0] + [holder(r.parent.get(q)) for q in joints]

    def local(o):
        return [(o[i, :3, 3], quat(o[i, :3, :3])) if i == 0 else (o[parents[i], :3, :3].T @ (o[i, :3, 3] - o[parents[i], :3, 3]), quat(o[parents[i], :3, :3].T @ o[i, :3, :3])) for i in range(len(o))]

    allp, allj, allw = (np.concatenate([m[x] for m in prims]) for x in "PJw")
    made, worst = {}, 0
    for name, frames in clips.items():
        os_ = [rigid(f) for f in frames]
        at = np.stack([np.einsum("nk,nkab,nb->na", allw, (o @ inv)[allj], np.c_[allp, np.ones(len(allp))])[:, :3] for o in os_])
        true = np.stack([(np.concatenate(skinned(f)) - floor) * k for f in frames[:: max(1, len(frames) // 4)]])
        worst = max(worst, np.abs(true - at[:: max(1, len(frames) // 4)]).max())
        # The feet on the ground go backwards as fast as the animal goes forwards.
        vz = (at[1:, :, 2] - at[:-1, :, 2]) * FPS
        y = (at[1:, :, 1] + at[:-1, :, 1]) / 2
        vy = (at[1:, :, 1] - at[:-1, :, 1]) * FPS
        # Low, going back and not up: planted, rather than being lifted or swung forward.
        near = (y < np.minimum(y.min(1, keepdims=True), y.min() + height * .08) + height * .03) & (-vz > height * .03) & (np.abs(vy) < -vz * .3)
        speed = float(np.median(-vz[near])) if near.sum() > 8 else 0
        made[name] = {"frames": [local(o) for o in os_], "speed": round(max(speed, 0), 2), "drift": round(float(os_[-1][1, 2, 3] - os_[0][1, 2, 3]), 2)}
    names = ["root"] + [r.nodes[q].get("name", f"bone{i}") for i, q in enumerate(joints)]
    return prims, names, parents, local(R0), inv, made, worst


def write(path, prims, names, parents, rest, inv, clips):
    """Every part's colour is the number of its role, in sixteenths: the coat goes on in the browser."""
    blob, views, accs = bytearray(), [], []

    def put(a, dt, ct, ty, bounds=False):
        a = np.asarray(a, dt)
        blob.extend(b"\0" * (-len(blob) % 4))
        views.append({"buffer": 0, "byteOffset": len(blob), "byteLength": a.nbytes})
        blob.extend(a.tobytes())
        x = {"bufferView": len(views) - 1, "componentType": ct, "count": len(a), "type": ty}
        if bounds:
            x["min"], x["max"] = np.atleast_1d(a.min(0)).tolist(), np.atleast_1d(a.max(0)).tolist()
        accs.append(x)
        return len(accs) - 1

    nodes = [{"name": n, "translation": x.tolist(), "rotation": q.tolist()} for n, (x, q) in zip(names, rest)]
    for i, p in enumerate(parents[1:], 1):
        nodes[p].setdefault("children", []).append(i)
    materials, out = [], []
    for m in prims:
        materials.append({"name": m["material"], "pbrMetallicRoughness": {"baseColorFactor": [ROLES.index(m["role"]) / 16] * 3 + [1], "metallicFactor": 0, "roughnessFactor": .85}})
        out.append({"attributes": {"POSITION": put(m["P"], "<f4", 5126, "VEC3", True), "NORMAL": put(m["N"], "<f4", 5126, "VEC3"), "JOINTS_0": put(m["J"], "<u2", 5123, "VEC4"), "WEIGHTS_0": put(m["w"], "<f4", 5126, "VEC4")},
                    "indices": put(m["t"].ravel(), "<u4", 5125, "SCALAR"), "material": len(materials) - 1})
    anims = []
    for name, c in clips.items():
        t = put(np.arange(len(c["frames"])) / FPS, "<f4", 5126, "SCALAR", True)
        a = {"name": name, "channels": [], "samplers": []}
        for i in range(1, len(names)):
            for way, slot, ty in (("translation", 0, "VEC3"), ("rotation", 1, "VEC4")):
                v = np.array([f[i][slot] for f in c["frames"]])
                if np.abs(v - rest[i][slot]).max() < 1e-5:
                    continue
                a["samplers"].append({"input": t, "output": put(v, "<f4", 5126, ty)})
                a["channels"].append({"sampler": len(a["samplers"]) - 1, "target": {"node": i, "path": way}})
        anims.append(a)
    nodes.append({"name": "body", "mesh": 0, "skin": 0})
    s = {"joints": list(range(len(names))), "inverseBindMatrices": put(inv.transpose(0, 2, 1).reshape(-1, 16), "<f4", 5126, "MAT4")}
    blob.extend(b"\0" * (-len(blob) % 4))
    doc = {"asset": {"version": "2.0"}, "scene": 0, "scenes": [{"nodes": [0, len(names)]}], "nodes": nodes, "meshes": [{"primitives": out}], "materials": materials, "skins": [s], "animations": anims, "bufferViews": views, "accessors": accs, "buffers": [{"byteLength": len(blob)}]}
    t = json.dumps(doc).encode()
    t += b" " * (-len(t) % 4)
    path.write_bytes(struct.pack("<4sII", b"glTF", 2, 28 + len(t) + len(blob)) + struct.pack("<I4s", len(t), b"JSON") + t + struct.pack("<I4s", len(blob), b"BIN\0") + bytes(blob))


def main():
    src = Path(sys.argv[1]) / "animals"
    OUT.mkdir(parents=True, exist_ok=True)
    listed = []
    for name, height in {**ANIMALS, **DINOSAURS}.items():
        with tempfile.TemporaryDirectory() as tmp:
            if name in ANIMALS:
                raw = src / "polypizza" / f"{name}.glb"
            else:
                raw = Path(tmp) / f"{name}.glb"
                run("animals_in_blender.py", next(src.glob(f"dinosaurs/**/FBX/{name}.fbx")), raw)
            n = [a["name"] for a in Rig(raw).J["animations"]]
            short = lambda c: re.sub(rf"^{name}_", "", c.split("|")[-1], flags=re.I)
            moves = {m: next((c for w in want for c in n if re.search(w, short(c), re.I)), None) for m, want in MOVES.items()}
            moves = {m: c for m, c in moves.items() if c}
            *body, clips, worst = bake(raw, height, list(dict.fromkeys(moves.values())))
        clips = {m: clips[c] for m, c in moves.items()}
        colors = {}
        for m in sorted(body[0], key=lambda m: len(m["t"])):
            m["role"] = role(name, m["material"])
            colors[m["role"]] = [round(float(x), 4) for x in m["color"]]
        write(OUT / f"{name}.glb", *body, clips)
        listed.append({"id": name, "label": LABEL.get(name, name), "file": f"{name}.glb", "height": height, "colors": colors, "ears": any(b.startswith("Ear") for b in body[1]), "moves": {m: c["speed"] if m in ("walk", "run") else 0 for m, c in clips.items()}})
        print(f"{name:16s} {sum(len(m['t']) for m in body[0]):5d} triangles, {len(body[1])} bones, off by {worst * 1000:.1f} mm at most, walks {clips['walk']['speed']} runs {clips['run']['speed']} m/s", {m: c["drift"] for m, c in clips.items() if abs(c["drift"]) > .1})
    (OUT / "list.json").write_text(json.dumps(listed))


if __name__ == "__main__":
    main()
