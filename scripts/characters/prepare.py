"""Turn downloaded bodies, clothes, props and animations into the files the web viewer plays.

    python scripts/characters/prepare.py DOWNLOADS OUTDIR

Everything is by Quaternius and CC0: the Universal Animation Library 1 and 2, the Universal Base
Characters, the Modular Character Outfits (Fantasy) and the Fantasy Props MegaKit, free editions.

For each body the output has a rig with every move on it (`<body>_rig.glb`) and one file of parts
(`<body>_parts.bin`): head and hands, clothes, hair and props, all bound to that rig. For the skin it
also records which garments lie over each point, so what is covered is left out and cannot poke
through. The poses are the artist's, carried from the animation libraries' mannequin to the body.
things.bin has what stands about in the scenes. manifest.json lists the moves, what they hold, how fast they travel, the parts and the textures.
"""
import glob, json, struct, sys
from pathlib import Path
from urllib.parse import unquote
import numpy as np
from PIL import Image
from parts import pack, two_sided

LIBRARY = "quaternius-ual/universal_animation_librarystandard/Animation Library[Standard]/Godot/AnimationLibrary_Godot_Standard.glb"
LIBRARY_2 = "quaternius-ual/universal_animation_library_2standard/Universal Animation Library 2 [Standard]/Unreal-Godot/UAL2_Standard.glb"
WARDROBE = "quaternius-outfits/outfits/Modular Character Outfits - Fantasy[Standard]"
BASES = "quaternius-outfits/bases/Universal Base Characters[Standard]"
PROPS = "quaternius-outfits/props"
SCENES = Path(__file__).resolve().parents[2] / "crates/thrum-stage/scenes"
FPS = 30
# The boots' soles are this far under the floor in the rest pose.
SOLE = .01
TYPES = {5120: "i1", 5121: "u1", 5122: "<i2", 5123: "<u2", 5125: "<u4", 5126: "<f4"}
WIDTH = {"SCALAR": 1, "VEC2": 2, "VEC3": 3, "VEC4": 4, "MAT4": 16}


def loop(label, clip, speed=0, enter=None, exit=None, items=""):
    """Goes on until something else is chosen. `speed` in m/s, or "feet" to measure it."""
    return {"label": label, "kind": "loop", "clips": [clip], "speed": speed, "enter": enter, "exit": exit, "items": items}


def once(label, *clips, how="still", **more):
    """Plays through and returns to what was going on. `+Clip` is from the second library."""
    return {"label": label, "kind": how, "clips": list(clips), **more}


GROUPS = [
    ("Move", [
        loop("Walk", "Walk_Loop", "feet"), loop("Formal walk", "Walk_Formal_Loop", "feet"), loop("Jog", "Jog_Fwd_Loop", "feet"), loop("Sprint", "Sprint_Loop", "feet"),
        loop("Crouch walk", "Crouch_Fwd_Loop", "feet"), loop("Carry", "+Walk_Carry_Loop", "feet"), loop("Push", "Push_Loop", "feet"), loop("Zombie walk", "+Zombie_Walk_Fwd_Loop", "feet"),
        loop("Swim", "Swim_Fwd_Loop", 1.2)]),
    ("Jump & dodge", [
        once("Jump", "Jump_Start@22", "Jump_Land", how="leap", lift=3), once("Ninja jump", "+NinjaJump_Start@26", "+NinjaJump_Land", how="leap", lift=3),
        once("Slide", "+Slide_Start", "+Slide_Exit", how="slide"), once("Roll", "Roll_RM", how="moved"), once("Climb up", "+ClimbUp_1m_RM", how="moved"),
        loop("Falling", "Jump_Loop"), loop("Ninja fall", "+NinjaJump_Idle_Loop"), loop("Long slide", "+Slide_Loop", 4.0)]),
    ("Fight", [
        once("Jab", "Punch_Jab"), once("Cross", "Punch_Cross"), once("Hook", "+Melee_Hook", "+Melee_Hook_Rec"), once("Fists up", "Punch_Enter"),
        loop("Sword ready", "Sword_Idle", items="sword"), once("Sword swing", "Sword_Attack_RM", how="moved", items="sword"), once("Slash 1", "+Sword_Regular_A", "+Sword_Regular_A_Rec", items="sword"),
        once("Slash 2", "+Sword_Regular_B", "+Sword_Regular_B_Rec", items="sword"), once("Slash 3", "+Sword_Regular_C", items="sword"), once("Sword combo", "+Sword_Regular_Combo", items="sword"),
        once("Sword dash", "+Sword_Dash_RM", how="moved", items="sword"), once("Sword block", "+Sword_Block", items="sword"), loop("Shield up", "+Idle_Shield_Loop", items="sword shield"),
        once("Shield bash", "+Shield_OneShot", items="sword shield"), once("Shield dash", "+Shield_Dash_RM", how="moved", items="sword shield"), once("Shield break", "+Idle_Shield_Break", items="sword shield"), once("Throw", "+OverhandThrow"),
        once("Zombie claw", "+Zombie_Scratch")]),
    ("Get hit", [
        once("Hit in chest", "Hit_Chest"), once("Hit in head", "Hit_Head"), once("Knocked back", "+Hit_Knockback_RM", how="moved"), once("Die", "Death01", hold=True), once("Get up", "+LayToIdle")]),
    ("Magic & pistol", [
        loop("Cast", "Spell_Simple_Idle_Loop", 0, "Spell_Simple_Enter", "Spell_Simple_Exit"), once("Shoot spell", "Spell_Simple_Shoot"), loop("Pistol ready", "Pistol_Idle_Loop"),
        once("Shoot", "Pistol_Shoot"), once("Reload", "Pistol_Reload"), loop("Aim ahead", "Pistol_Aim_Neutral"), loop("Aim up", "Pistol_Aim_Up"), loop("Aim down", "Pistol_Aim_Down")]),
    ("Stand & sit", [
        loop("Idle", "Idle_Loop"), loop("Crouch", "Crouch_Idle_Loop"), loop("Arms folded", "+Idle_FoldArms_Loop"), loop("Talk", "Idle_Talking_Loop"), loop("On the phone", "+Idle_TalkingPhone_Loop"),
        once("Thumbs up", "+Yes"), loop("Shake no", "+Idle_No_Loop"), loop("Dance", "Dance_Loop"), loop("Sit", "Sitting_Idle_Loop", 0, "Sitting_Enter", "Sitting_Exit", "chair"),
        loop("Sit & talk", "Sitting_Talking_Loop", 0, "Sitting_Enter", "Sitting_Exit", "chair"), loop("Lean on rail", "+Idle_Rail_Loop"), once("Call out", "+Idle_Rail_Call"), loop("Hold torch", "Idle_Torch_Loop"),
        loop("Hold lantern", "+Idle_Lantern_Loop"), loop("Tread water", "Swim_Idle_Loop"), loop("Drive", "Driving_Loop"), loop("Zombie", "+Zombie_Idle_Loop"), loop("T-pose", "A_TPose")]),
    ("Work", [
        once("Use", "Interact"), once("Pick up", "PickUp_Table"), once("Open chest", "+Chest_Open"), once("Eat or drink", "+Consume", items="mug"), loop("Fix", "Fixing_Kneeling"), loop("Chop tree", "+TreeChopping_Loop", items="axe"),
        once("Harvest", "+Farm_Harvest"), once("Plant seed", "+Farm_PlantSeed"), once("Water plants", "+Farm_Watering")]),
]


class Glb:
    def __init__(self, path):
        if str(path).endswith(".gltf"):
            self.j = json.loads(Path(path).read_text(encoding="utf-8"))
            self.bin = (Path(path).parent / unquote(self.j["buffers"][0]["uri"])).read_bytes()
            return
        b = Path(path).read_bytes()
        n = struct.unpack("<I", b[12:16])[0]
        self.j, self.bin = json.loads(b[20:20 + n]), b[28 + n:]

    def view(self, i):
        v = self.j["bufferViews"][i]
        o = v.get("byteOffset", 0)
        return self.bin[o:o + v["byteLength"]], v.get("byteStride")

    def acc(self, i):
        a = self.j["accessors"][i]
        w, t = WIDTH[a["type"]], np.dtype(TYPES[a["componentType"]])
        raw, stride = self.view(a["bufferView"])
        raw = raw[a.get("byteOffset", 0):]
        if stride and stride != w * t.itemsize:
            x = np.stack([np.frombuffer(raw, t, w, k * stride) for k in range(a["count"])])
        else:
            x = np.frombuffer(raw, t, a["count"] * w).reshape(-1, w)
        x = x.astype(float)
        return x / np.iinfo(t).max if a.get("normalized") else x


def mat(t, q, s):
    x, y, z, w = q / np.linalg.norm(q)
    m = np.eye(4)
    m[:3, :3] = np.array([[1 - 2 * (y * y + z * z), 2 * (x * y - z * w), 2 * (x * z + y * w)],
                          [2 * (x * y + z * w), 1 - 2 * (x * x + z * z), 2 * (y * z - x * w)],
                          [2 * (x * z - y * w), 2 * (y * z + x * w), 1 - 2 * (x * x + y * y)]]) * s
    m[:3, 3] = t
    return m


def quat(m):
    k = np.array([[m[0, 0] - m[1, 1] - m[2, 2], 0, 0, 0], [m[0, 1] + m[1, 0], m[1, 1] - m[0, 0] - m[2, 2], 0, 0],
                  [m[0, 2] + m[2, 0], m[1, 2] + m[2, 1], m[2, 2] - m[0, 0] - m[1, 1], 0],
                  [m[2, 1] - m[1, 2], m[0, 2] - m[2, 0], m[1, 0] - m[0, 1], np.trace(m)]]) / 3
    v = np.linalg.eigh(k, UPLO="L")[1][:, -1]
    return v if v[3] >= 0 else -v



def trs(n):
    if "matrix" in n:
        m = np.array(n["matrix"]).reshape(4, 4).T
        s = np.linalg.norm(m[:3, :3], axis=0)
        return m[:3, 3], quat(m[:3, :3] / s), s
    return np.array(n.get("translation", [0, 0, 0.])), np.array(n.get("rotation", [0, 0, 0, 1.])), np.array(n.get("scale", [1, 1, 1.]))


class Rig:
    """The node tree of a file: its rest pose and its clips, as world matrices per frame."""

    def __init__(self, path):
        self.g = Glb(path)
        self.J = self.g.j
        self.nodes = self.J["nodes"]
        self.parent = {c: i for i, n in enumerate(self.nodes) for c in n.get("children", [])}
        self.order = []
        def visit(i):
            self.order.append(i)
            for c in self.nodes[i].get("children", []):
                visit(c)
        for i in range(len(self.nodes)):
            if i not in self.parent:
                visit(i)
        self.base = {i: trs(self.nodes[i]) for i in self.order}
        self.rest = self.world(self.base)
        self.named = {n.get("name"): i for i, n in enumerate(self.nodes)}

    def world(self, local):
        w = {}
        for i in self.order:
            m = mat(*local[i])
            w[i] = w[self.parent[i]] @ m if i in self.parent else m
        return w

    def clip(self, name):
        a = next(a for a in self.J["animations"] if a["name"] == name)
        tracks, end = [], 0
        for c in a["channels"]:
            s = a["samplers"][c["sampler"]]
            t, v = self.g.acc(s["input"])[:, 0], self.g.acc(s["output"])
            if s.get("interpolation") == "CUBICSPLINE":
                v = v[1::3]
            tracks.append((c["target"]["node"], c["target"]["path"], t, v, s.get("interpolation") == "STEP"))
            end = max(end, t[-1])
        frames = []
        for f in range(int(round(end * FPS)) + 1):
            local = {i: [x.copy() for x in b] for i, b in self.base.items()}
            for node, path, t, v, step in tracks:
                k = int(np.clip(np.searchsorted(t, f / FPS, "right") - 1, 0, len(t) - 1))
                h = min(k + 1, len(t) - 1)
                u = 0 if step or h == k else np.clip((f / FPS - t[k]) / (t[h] - t[k]), 0, 1)
                a_, b_ = v[k], v[h]
                if path == "rotation":
                    b_ = b_ if a_ @ b_ >= 0 else -b_
                local[node][{"translation": 0, "rotation": 1, "scale": 2}[path]] = a_ + (b_ - a_) * u
            frames.append(self.world(local))
        return frames


def unscaled(m):
    return m[:3, :3] / np.linalg.norm(m[:3, :3], axis=0)


def ual_name(n):
    """A bone of the second Quaternius library by its name in the first."""
    side = {"_l": ".L", "_r": ".R"}.get(n[-2:], "")
    b = n[:-2] if side else n
    whole = {"root": "root", "pelvis": "DEF-hips", "neck_01": "DEF-neck", "Head": "DEF-head", "spine_01": "DEF-spine.001", "spine_02": "DEF-spine.002", "spine_03": "DEF-spine.003",
             "clavicle": "DEF-shoulder", "upperarm": "DEF-upper_arm", "lowerarm": "DEF-forearm", "hand": "DEF-hand", "thigh": "DEF-thigh", "calf": "DEF-shin", "foot": "DEF-foot", "ball": "DEF-toe"}
    if b in whole:
        return whole[b] + side
    finger, _, k = b.partition("_")
    return f"DEF-{'' if finger == 'thumb' else 'f_'}{finger}.{k}{side}"


def onto(frames, a, b, name):
    """Frames of rig `a` on rig `b`, whose bone `n` is `name(n)` in `a`. Every bone makes the same turn
    away from rest."""
    pairs = {i: a.named[name(n)] for n, i in b.named.items() if n and name(n) in a.named}
    root, hips = b.named["root"], b.named["pelvis"]
    k = b.rest[hips][1, 3] / a.rest[pairs[hips]][1, 3]
    turn = {i: unscaled(a.rest[q]).T @ unscaled(b.rest[i]) for i, q in pairs.items()}
    out = []
    for w in frames:
        o = {}
        for i in b.order:
            m = (o[b.parent[i]] if i in b.parent else np.eye(4)) @ mat(*b.base[i])
            if i in pairs:
                m[:3, :3] = unscaled(w[pairs[i]]) @ turn[i]
            if i == root:
                m[:3, 3] = w[pairs[i]][:3, 3] * k
            if i == hips:
                m[:3, 3] = b.rest[i][:3, 3] + (w[pairs[i]][:3, 3] - a.rest[pairs[i]][:3, 3]) * k + [0, SOLE if a.named.get("pelvis") else 0, 0]
            o[i] = m
        out.append(o)
    return out


def geometry(rig, node, prim, pose=None):
    """A primitive in its rig's rest pose, or in another rig's when `pose` gives its bones' rests by name."""
    g, at = rig.g, prim["attributes"]
    p, n, uv = g.acc(at["POSITION"]), g.acc(at["NORMAL"]), g.acc(at["TEXCOORD_0"])
    if "skin" in node:
        s = rig.J["skins"][node["skin"]]
        ib = g.acc(s["inverseBindMatrices"]).reshape(-1, 4, 4).transpose(0, 2, 1)
        names = [rig.nodes[q]["name"] for q in s["joints"]]
        M = np.stack([(pose[k] if pose else rig.rest[q]) @ b for k, q, b in zip(names, s["joints"], ib)])
        j, w = g.acc(at["JOINTS_0"]).astype(int), g.acc(at["WEIGHTS_0"])
        w = w / np.maximum(w.sum(1, keepdims=True), 1e-9)
        m = np.einsum("nk,nkab->nab", w, M[j])
        j = np.array(names)[j]
    else:
        m = np.tile(rig.rest[rig.order[next(k for k, i in enumerate(rig.order) if rig.nodes[i] is node)]], (len(p), 1, 1))
        j, w = None, None
    p = np.einsum("nab,nb->na", m[:, :3, :3], p) + m[:, :3, 3]
    n = np.einsum("nab,nb->na", m[:, :3, :3], n)
    n /= np.maximum(np.linalg.norm(n, axis=1, keepdims=True), 1e-9)
    return {"p": p, "n": n, "uv": uv, "j": j, "w": w, "t": g.acc(prim["indices"]).astype(int).reshape(-1, 3)}


def primitives(rig):
    for n in rig.nodes:
        if "mesh" in n:
            for prim in rig.J["meshes"][n["mesh"]]["primitives"]:
                yield n, prim, rig.J["materials"][prim["material"]]["name"]


def covered(skin, cloth, reach, back):
    """Which skin points have cloth just over them, or just under where they would poke through."""
    p, n = skin["p"], skin["n"]
    A, B, C = (cloth["p"][cloth["t"][:, k]] for k in range(3))
    e1, e2 = B - A, C - A
    lo, hi = cloth["p"].min(0) - reach, cloth["p"].max(0) + reach
    out = np.zeros(len(p), bool)
    near = np.where(((p > lo - back) & (p < hi + back)).all(1))[0]
    mid, size = (A + B + C) / 3, np.maximum(np.linalg.norm(e1, axis=1), np.linalg.norm(e2, axis=1)).max()
    for chunk in np.array_split(near, max(1, len(near) // 64)):
        o = p[chunk] - n[chunk] * back
        keep = (np.linalg.norm(mid[None] - p[chunk][:, None], axis=2) < reach + back + size).any(0)
        a, u, v = A[keep][None], e1[keep][None], e2[keep][None]
        d = n[chunk][:, None]
        h = np.cross(d, v)
        det = (u * h).sum(2)
        f = 1 / np.where(np.abs(det) < 1e-12, np.inf, det)
        s = o[:, None] - a
        x = f * (s * h).sum(2)
        q = np.cross(s, u)
        y, t = f * (d * q).sum(2), f * (v * q).sum(2)
        out[chunk] = ((x >= -1e-3) & (y >= -1e-3) & (x + y <= 1.001) & (t > 0) & (t < back + reach) & (np.cross(u, v) * d).sum(2).__gt__(0)).any(1)
    return out


def things(src, out):
    """What stands about in the scenes: every kind they name that the props pack has."""
    parts = []
    for scene in sorted(SCENES.glob("*.json")):
        for kind in json.loads(scene.read_text(encoding="utf-8"))["kinds"]:
            file = next(iter(glob.glob(glob.escape(str(src / PROPS)) + f"/**/{kind}.gltf", recursive=True)), None)
            if not file or any(p["id"] == kind for p in parts):
                continue
            r = Rig(file)
            for n, prim, mat_ in primitives(r):
                m = geometry(r, n, prim)
                k = len(m["p"])
                m |= {"j": np.zeros((k, 4), int), "w": np.tile([1.0, 0, 0, 0], (k, 1))}
                trim = "cloth" if "Banner" in mat_ else mat_.split("_")[2].lower()
                parts.append({"id": kind, "material": "trim_" + trim, "mesh": two_sided(m) if trim == "cloth" else m})
    blob = pack(parts, ["root"])
    (out / "things.bin").write_bytes(blob)
    print(f"things: {len({p['id'] for p in parts})} kinds, {len(blob) / 1e6:.1f} MB")


BODIES = {
    "male": {"label": "Male", "base": "Superhero_Male_FullBody", "file": "Male", "hair": ["Hair_SimpleParted", "Hair_Buzzed", "Hair_Long", "Hair_Buns", "Hair_Beard"], "kneepads": "Feet_KneePads", "shoulder": "Acc_Pauldron"},
    "female": {"label": "Female", "base": "Superhero_Female_FullBody", "file": "Female", "hair": ["Hair_Long", "Hair_Buns", "Hair_BuzzedFemale", "Hair_SimpleParted"], "kneepads": "Feet_Kneepads", "shoulder": "Acc_Pauldrons"},
}
CLOTHES = {"peasant": ["Body", "Arms", "Legs", "Feet"], "ranger": ["Body", "Arms", "Legs", "Feet_Boots", "Head_Hood", "Body_Belts", "Arms_Bracer", "kneepads", "shoulder"]}
SLOT = {"Feet_Boots": "feet", "Feet": "feet", "Head_Hood": "hood", "Body_Belts": "belts", "Arms_Bracer": "bracers"}


def shoulders(m, rest, jx):
    """A ball in each sleeve's top, in its own colour, so that seen from the chest it has no hole."""
    out = {k: [] for k in ("p", "n", "uv", "j", "w", "t")}
    u, v = np.meshgrid(np.linspace(0, np.pi, 13), np.linspace(0, 2 * np.pi, 21), indexing="ij")
    d = np.stack([np.sin(u) * np.cos(v), np.cos(u), np.sin(u) * np.sin(v)], -1).reshape(-1, 3)
    f = np.array([t for a in range(12) for b in range(20) for t in ((a * 21 + b, a * 21 + b + 1, a * 21 + b + 21), (a * 21 + b + 1, a * 21 + b + 22, a * 21 + b + 21))])
    for side, s in (("l", 1), ("r", -1)):
        joint = rest[f"upperarm_{side}"][:3, 3]
        ring = np.where((m["p"][:, 0] * s > joint[0] * s + .01) & (m["p"][:, 0] * s < joint[0] * s + .09))[0]
        middle = m["p"][ring].mean(0)
        size = np.median(np.linalg.norm((m["p"][ring] - middle)[:, 1:], axis=1)) * 1.05
        n = len(d)
        out["t"].append(f + sum(len(x) for x in out["p"]))
        out["p"].append(middle + d * size); out["n"].append(d)
        out["uv"].append(np.tile(np.median(m["uv"][ring[:1]], axis=0), (n, 1)))
        out["j"].append(np.tile([jx[f"upperarm_{side}"], 0, 0, 0], (n, 1))); out["w"].append(np.tile([1.0, 0, 0, 0], (n, 1)))
    return {k: np.concatenate(v) for k, v in out.items()}


def grip(hand, x, y, at):
    """Where a prop goes: its own X and Y along these directions of the rest pose, and which point of it is held."""
    m = np.eye(4)
    x, y = np.array(x, float), np.array(y, float)
    m[:3, :3] = np.stack([x, y, np.cross(x, y)], 1)
    m[:3, 3] = hand - m[:3, :3] @ np.array(at, float)
    return m


def prop_places(rest):
    """In the rest pose the arms are held out sideways, palms down, thumbs forward."""
    at = lambda n: rest[n][:3, 3]
    fist = lambda s: np.array([at(f"middle_01_{s}")[0], at(f"middle_01_{s}")[1] - .032, (at(f"index_01_{s}")[2] + at(f"pinky_01_{s}")[2]) / 2])
    r, l = fist("r"), fist("l")
    return {"sword": ("Sword_Bronze", "hand_r", grip(r, [-1, 0, 0], [0, 0, 1], [0, -.06, 0])),
            "axe": ("Axe_Bronze", "hand_r", grip(r, [1, 0, 0], [0, 0, 1], [0, -.24, 0])),
            "mug": ("Mug", "hand_r", grip(r, [1, 0, 0], [0, 0, 1], [.1, .09, 0])),
            "shield": ("Shield_Wooden", "hand_l", grip(l, [-1, 0, 0], [0, 0, 1], [0, 0, .0])),
            "chair": ("Chair_1", "root", np.array([[1, 0, 0, 0], [0, 1, 0, 0], [0, 0, 1, -.24], [0, 0, 0, 1.0]]))}


def build(key, src, out, libs):
    me = BODIES[key]
    find = lambda sub, pat: next(iter(sorted(glob.glob(glob.escape(str(src / sub)) + "/" + pat, recursive=True))))
    parts_dir = WARDROBE + "/Exports/glTF (Godot-Unreal)/Modular Parts"
    R0 = Rig(find(WARDROBE + "/Exports/glTF (Godot-Unreal)/Outfits", me["file"] + "_Ranger.gltf"))
    J, nodes, parent, order, rest = R0.J, R0.nodes, R0.parent, R0.order, R0.rest
    skin_joints = set(J["skins"][0]["joints"])
    joints = [i for i in order if i in skin_joints and "leaf" not in nodes[i]["name"]]
    names = [nodes[q]["name"] for q in joints]
    jx = {n: k for k, n in enumerate(names)}
    rests = {nodes[i].get("name"): rest[i] for i in order}

    def bind(m):
        """Joint numbers of this rig from bone names; a leaf bone's share goes to its parent."""
        up = lambda n: n if n in jx else nodes[parent[R0.named[n]]]["name"]
        return m | {"j": np.vectorize(lambda n: jx[up(n)])(m["j"])}

    # ---------------------------------------------------------------- parts
    parts = []
    add = lambda id, mat, m, **more: parts.append({"id": id, "material": mat, "mesh": m, **more})
    cloth = []
    for style, list_ in CLOTHES.items():
        for piece in list_:
            r = Rig(find(parts_dir, f"{me['file']}_{style.capitalize()}_{me.get(piece, piece)}.gltf"))
            m = [bind(geometry(r, n, prim, rests)) for n, prim, _ in primitives(r)][0]
            slot = SLOT.get(piece, piece.lower())
            if slot == "arms":
                add(f"{style}_cap", style, shoulders(m, rests, jx))
            cloth.append((f"{style}_{slot}", m, .025 if slot == "hood" else .05))
            add(f"{style}_{slot}", style, two_sided(m) if slot in ("body", "arms", "legs", "hood", "feet") else m, lined=slot in ("body", "arms", "legs", "hood", "feet"))
    base = Rig(find(BASES + "/Base Characters/Godot - UE", me["base"] + ".gltf"))
    for n, prim, mat_ in primitives(base):
        m = bind(geometry(base, n, prim, rests))
        if "Superhero" in mat_:
            cover = np.zeros(len(m["p"]), np.uint32)
            share = lambda *b: np.sum(m["w"] * np.array([n.startswith(b) for n in names])[m["j"]], axis=1)
            head = share("Head", "neck") > .4
            for b, (_, c, reach) in enumerate(cloth):
                # The body under the clothes is bulkier than they are, so look a hand's breadth inwards too;
                # only the head keeps to what is close.
                over = np.where(head, covered(m, c, .02, .02), covered(m, c, reach, .10))
                if cloth[b][0].endswith("_arms"):  # bare arm begins where the sleeve ends, all the way round
                    arm = share("upperarm", "lowerarm", "hand", "thumb", "index", "middle", "ring", "pinky") > .5
                    bare = np.abs(m["p"][:, 0]) > np.abs(c["p"][:, 0]).max() - .012
                    hands = share("hand", "thumb", "index", "middle", "ring", "pinky") > .5
                    over = np.where(arm & ~hands, ~bare, over)
                cover |= over.astype(np.uint32) << b
            # Every outfit has a top, sleeves and legs: what is always inside them never shows.
            cover[share("pelvis", "spine_01", "spine_02", "thigh", "calf", "foot", "ball", "upperarm") > .5] = 0xffffffff
            add("skin", f"skin_{key}", m, cover=cover)
        else:
            add("eyes" if "Eye" in mat_ else "brows", "eyes" if "Eye" in mat_ else f"hair_{mat_[-1]}", m)
    for h in me["hair"]:
        r = Rig(find(BASES + "/Hairstyles/Rigged to Head Bone/glTF (Godot -Unreal)", h + ".gltf"))
        n, prim, mat_ = next(primitives(r))
        add(h.lower(), f"hair_{mat_[-1]}", two_sided(bind(geometry(r, n, prim, rests))))
    for id, (file, bone, place) in prop_places(rests).items():
        r = Rig(find(PROPS, f"**/{file}.gltf"))
        for n, prim, mat_ in primitives(r):
            m = geometry(r, n, prim)
            m["p"] = m["p"] @ place[:3, :3].T + place[:3, 3]
            m["n"] = m["n"] @ place[:3, :3].T
            k = len(m["p"])
            m |= {"j": np.tile([jx[bone], 0, 0, 0], (k, 1)), "w": np.tile([1.0, 0, 0, 0], (k, 1))}
            add(id, "trim_" + mat_.split("_")[2].lower(), m)

    blob = pack(parts, names, [c[0] for c in cloth])
    (out / f"{key}_parts.bin").write_bytes(blob)
    print(f"{key}: {len(parts)} parts, {len(blob) / 1e6:.1f} MB")

    # ---------------------------------------------------------------- moves
    def rigid(w):
        o = np.tile(np.eye(4), (len(joints), 1, 1))
        for k, q in enumerate(joints):
            o[k, :3, :3], o[k, :3, 3] = unscaled(w[q]), w[q][:3, 3]
        return o

    def bones(w):
        """Rotation and place of every joint against its parent joint."""
        o = []
        for q in joints:
            u = parent.get(q)
            while u is not None and nodes[u].get("name") not in jx:
                u = parent.get(u)
            r, x = unscaled(w[q]), w[q][:3, 3]
            if u is not None:
                ru = unscaled(w[u])
                r, x = ru.T @ r, ru.T @ (x - w[u][:3, 3])
            o.append((x, quat(r)))
        return o, np.array([w[q][:3, 3] for q in joints])

    inv_rest = np.linalg.inv(rigid(rest))
    lib1, lib2 = libs

    def sample(name):
        name, _, cut = name.partition("@")
        cut = int(cut) if cut else None
        if name.startswith("+"):
            w = lib2.clip(name[1:])[:cut]
        else:
            w = onto(lib1.clip(name)[:cut], lib1, lib2, ual_name)
        w = onto(w, lib2, R0, lambda n: n)
        b = [bones(f) for f in w]
        return [x[0] for x in b], np.array([x[1] for x in b]), 0, np.array([rigid(f) for f in w])

    shoe = next(m for id, m, _ in cloth if id == "ranger_feet")
    P, W, JO = shoe["p"], shoe["w"], shoe["j"]
    foot = np.array([n.startswith(("foot", "ball")) for n in names])
    sole = np.where((P[:, 1] < .2) & (np.sum(W * foot[JO], axis=1) > .5))[0]

    def ground_speed(mats):
        """The part of the sole on the ground moves backwards at the walking speed."""
        skin = np.stack([w @ inv_rest for w in mats])  # frame, joint
        ph = np.c_[P[sole], np.ones(len(sole))]
        at = np.einsum("nk,fnkab,nb->fna", W[sole], skin[:, JO[sole]], ph)[..., :3]
        v = (at[1:] - at[:-1]) * FPS
        y = (at[1:, :, 1] + at[:-1, :, 1]) / 2
        low = [np.median(-v[f][y[f] <= np.sort(y[f])[max(4, len(sole) // 100)], 2]) for f in range(len(v))]
        floor = np.array([y[f].min() for f in range(len(v))])
        # While the sole is flat its speed holds steady; heel strike and toe-off scatter around it.
        # The tightest half of the samples is that plateau.
        v = np.sort(np.array(low)[floor < floor.min() + .05])
        h = (len(v) + 1) // 2
        k = int(np.argmin(v[h - 1:] - v[:len(v) - h + 1]))
        return float(np.median(v[k:k + h]))

    def join(parts, blend=4):
        out = list(parts[0])
        for p in parts[1:]:
            for k in range(blend):
                u = (k + 1) / (blend + 1)
                a, b = out[len(out) - blend + k], p[k]
                out[len(out) - blend + k] = [(x + (y - x) * u, (q + ((r if q @ r >= 0 else -r) - q) * u)) for (x, q), (y, r) in zip(a, b)]
            out += p[blend:]
        return [[(x, q / np.linalg.norm(q)) for x, q in f] for f in out]

    def onward(parts):
        """Pieces laid end to end: each starts where the one before left the root."""
        out = [parts[0]]
        for p in parts[1:]:
            step = out[-1][0][-1][0][0] - p[0][0][0][0]
            step = step * [1, 0, 1]
            out.append(([[(x + step if b == 0 else x, q) for b, (x, q) in enumerate(f)] for f in p[0]], *p[1:]))
        return out

    clips, groups, used = {}, [], set()
    # The jump in its parts, poses only, for a scene where the ground decides when it ends.
    for id, name in (("jump_start", "Jump_Start@22"), ("jump_land", "Jump_Land")):
        clips[id] = sample(name)[0]
    still = lambda n: {"carry": [0.0, 0.0], "travel": [0.0, 0.0]}
    for title, specs in GROUPS:
        items = []
        for spec in specs:
            kind = spec["kind"]
            id = spec["label"].lower().replace(" ", "_").replace("&", "and")
            used.update(c.partition("@")[0] for c in [*spec["clips"], spec.get("enter"), spec.get("exit")] if c)
            parts = [sample(c) for c in spec["clips"]]
            item = {"id": id, "label": spec["label"], "items": spec.get("items", "").split()}
            if kind == "loop":
                fr = parts[0][0]
                item |= {"loop": True, "speed": round(ground_speed(parts[0][3]) if spec["speed"] == "feet" else spec["speed"], 2)}
                for end in ("enter", "exit"):
                    if spec[end]:
                        clips[spec[end]] = sample(spec[end])[0]
                        item[end] = {"id": spec[end], **still(0)}
                note = f"{item['speed']} m/s"
            else:
                fr = join([p[0] for p in onward(parts)]) if len(parts) > 1 else parts[0][0]
                n = len(fr)
                # Start on the spot: pieces of a longer routine begin where it had got to.
                spot = fr[0][0][0] * [1, 0, 1]
                fr = [[(x - spot if b == 0 else x, q) for b, (x, q) in enumerate(f)] for f in fr]
                # Some clips walk the root along without saying so in their name.
                if kind == "still" and max(abs(f[0][0][2] - fr[0][0][0][2]) for f in fr) > .05:
                    kind = "moved"
                carry, travel = np.zeros(n), np.zeros(n)
                if kind == "leap":  # poses only: height and flight are the game's, a plain ballistic arc
                    off, air = spec["lift"], len(parts[0][0]) - 4 - spec["lift"]
                    fr = [[(x.copy(), q) for x, q in f] for f in fr]
                    for k in range(air + 1):
                        fr[off + k][0][0][1] += .5 * 9.81 * (k / FPS) * ((air - k) / FPS)
                    carry[off:off + air + 1] = 1
                elif kind == "moved":  # the artist's own travel, taken out of the pose and given to the floor
                    z = np.array([f[0][0][2] for f in fr])
                    fr = [[(x - [0, 0, z[k] - z[0]] if b == 0 else x, q) for b, (x, q) in enumerate(f)] for k, f in enumerate(fr)]
                    travel = np.gradient(z, 1 / FPS)
                elif kind == "slide":  # in at a run, friction takes it off
                    travel = 5.5 * (1 - np.linspace(0, 1, n)) + .3
                item |= {"carry": np.round(carry, 2).tolist(), "travel": np.round(travel, 2).tolist(), "hold": bool(spec.get("hold"))}
                note = f"travels {travel.sum() / FPS:.1f} m"
            clips[id] = fr
            items.append(item)
            0 and print(f"   {title:15s} {spec['label']:14s} {len(fr) / FPS:4.1f} s  {note}")
        groups.append({"label": title, "items": items})

    # ---------------------------------------------------------------- rig file
    blob, views, accs = bytearray(), [], []
    def put(a, dt, ct, ty, bounds=False):
        a = np.asarray(a, dt)
        while len(blob) % 4:
            blob.append(0)
        views.append({"buffer": 0, "byteOffset": len(blob), "byteLength": a.nbytes})
        blob.extend(a.tobytes())
        x = {"bufferView": len(views) - 1, "componentType": ct, "count": len(a), "type": ty}
        if bounds:
            x["min"], x["max"] = np.atleast_1d(a.min(0)).tolist(), np.atleast_1d(a.max(0)).tolist()
        accs.append(x)
        return len(accs) - 1
    rb, _ = bones(rest)
    rig_nodes = [{"name": n, "translation": x.tolist(), "rotation": q.tolist()} for n, (x, q) in zip(names, rb)]
    for k, q in enumerate(joints):
        u = parent.get(q)
        if u is not None and nodes[u].get("name") in jx:
            rig_nodes[jx[nodes[u]["name"]]].setdefault("children", []).append(k)
    # The importer wants a skinned mesh to find the skeleton by: one speck of a triangle.
    speck = {"attributes": {"POSITION": put([[0, 0, 0], [1e-4, 0, 0], [0, 1e-4, 0]], "<f4", 5126, "VEC3", True), "JOINTS_0": put(np.zeros((3, 4)), "<u2", 5123, "VEC4"),
                            "WEIGHTS_0": put([[1, 0, 0, 0]] * 3, "<f4", 5126, "VEC4")}, "indices": put([0, 1, 2], "<u4", 5125, "SCALAR")}
    anims = []
    for name, fr in clips.items():
        t = put(np.arange(len(fr)) / FPS, "<f4", 5126, "SCALAR", True)
        a = {"name": name, "channels": [], "samplers": []}
        for k in range(len(joints)):
            for path, slot, ty in (("translation", 0, "VEC3"), ("rotation", 1, "VEC4")):
                v = np.array([f[k][slot] for f in fr])
                if k and np.abs(v - rb[k][slot]).max() < 1e-4:
                    continue  # never leaves the rest pose
                a["samplers"].append({"input": t, "output": put(v, "<f4", 5126, ty)})
                a["channels"].append({"sampler": len(a["samplers"]) - 1, "target": {"node": k, "path": path}})
        anims.append(a)
    rig_nodes.append({"name": "body", "mesh": 0, "skin": 0})
    skin = {"joints": list(range(len(joints))), "inverseBindMatrices": put(inv_rest.transpose(0, 2, 1).reshape(-1, 16), "<f4", 5126, "MAT4")}
    while len(blob) % 4:
        blob.append(0)
    doc = {"asset": {"version": "2.0"}, "scene": 0, "scenes": [{"nodes": [0, len(joints)]}], "nodes": rig_nodes, "meshes": [{"primitives": [speck]}], "skins": [skin],
           "animations": anims, "bufferViews": views, "accessors": accs, "buffers": [{"byteLength": len(blob)}]}
    js = json.dumps(doc).encode()
    js += b" " * (-len(js) % 4)
    (out / f"{key}_rig.glb").write_bytes(struct.pack("<4sII", b"glTF", 2, 28 + len(js) + len(blob)) + struct.pack("<I4s", len(js), b"JSON") + js + struct.pack("<I4s", len(blob), b"BIN\0") + bytes(blob))
    return {"id": key, "label": me["label"], "rig": f"{key}_rig.glb", "parts": f"{key}_parts.bin", "hair": [h.lower() for h in me["hair"]], "groups": groups}


def textures(src, out):
    """Phone-sized JPEGs: colour, normal map, and roughness and metal packed as glTF does."""
    find = lambda sub, pat: next(iter(sorted(glob.glob(glob.escape(str(src / sub)) + "/" + pat, recursive=True))))
    made = {}
    def save(name, image, size, quality=88):
        image.convert("RGB").resize((size, size), Image.LANCZOS).save(out / name, quality=quality, subsampling=0)
        return name
    def rough(path=None, value=.7):
        g = Image.open(path).convert("L") if path else Image.new("L", (8, 8), int(value * 255))
        return Image.merge("RGB", (Image.new("L", g.size, 255), g, Image.new("L", g.size, 0)))
    def dull(orm):
        """Bare metal shows its surroundings, and the page has none to show: make it part paint."""
        r, g, b = orm.convert("RGB").split()
        return Image.merge("RGB", (r, g, b.point(lambda x: int(x * .35))))
    T = WARDROBE + "/Textures"
    for style in ("Peasant", "Ranger"):
        k = style.lower()
        made[k] = {"color": [save(f"{k}_{n}.jpg", Image.open(find(T, f"{style}/T_{style}{s}_BaseColor.png")), 2048) for n, s in enumerate(("", "_2", "_3"))],
                   "normal": save(f"{k}_n.jpg", Image.open(find(T, f"{style}/T_{style}_Normal.png")), 1024, 92), "orm": save(f"{k}_orm.jpg", Image.open(find(T, f"{style}/T_{style}_ORM.png")), 1024)}
    B = BASES + "/Base Characters"
    for body, color in (("Male", "T_Superhero_Male_Dark.png"), ("Female", "T_Superhero_Female_Dark_BaseColor.png")):
        k = f"skin_{body.lower()}"
        made[k] = {"color": [save(f"{k}.jpg", Image.open(find(B, f"Godot - UE/{color}")), 2048)], "normal": save(f"{k}_n.jpg", Image.open(find(B, f"Textures/Normals Unity - Godot/T_Superhero_{body}_Normal.png")), 1024, 92),
                   "orm": save(f"{k}_orm.jpg", rough(find(B, f"Godot - UE/T_Superhero_{body}_Roughness.png")), 1024)}
    for n in "12":
        made[f"hair_{n}"] = {"color": [save(f"hair_{n}.jpg", Image.open(find(B, f"Textures/T_Hair_{n}_BaseColor.png")), 1024)], "normal": save(f"hair_{n}_n.jpg", Image.open(find(B, f"Textures/Normals Unity - Godot/T_Hair_{n}_Normal.png")), 1024, 92),
                             "orm": save(f"hair_{n}_orm.jpg", rough(), 8)}
    made["eyes"] = {"color": [save("eyes.jpg", Image.open(find(B, "Textures/T_Eye_Brown.png")), 256, 94)], "normal": None, "orm": save("eyes_orm.jpg", rough(value=.25), 8)}
    for trim in ("Props", "Metal", "Furniture", "Cloth"):
        k = f"trim_{trim.lower()}"
        made[k] = {"color": [save(f"{k}.jpg", Image.open(find(PROPS, f"**/T_Trim_{trim}_BaseColor.png")), 1024)], "normal": save(f"{k}_n.jpg", Image.open(find(PROPS, f"**/T_Trim_{trim}_Normal.png")), 1024, 92),
                   "orm": save(f"{k}_orm.jpg", dull(Image.open(find(PROPS, f"**/T_Trim_{trim}_ORM.png"))), 512)}
    return made


def main():
    src, out = Path(sys.argv[1]), Path(sys.argv[2])
    out.mkdir(parents=True, exist_ok=True)
    libs = Rig(src / LIBRARY), Rig(src / LIBRARY_2)
    bodies = [build(k, src, out, libs) for k in BODIES]
    things(src, out)
    (out / "manifest.json").write_text(json.dumps({"credit": "Bodies, clothes, props and animations: Quaternius (CC0)", "bodies": bodies, "materials": textures(src, out)}))
    print(f"{sum(f.stat().st_size for f in out.iterdir()) / 1e6:.0f} MB in all")


if __name__ == "__main__":
    main()
