"""Put a character of one's own into the yard.

    python scripts/characters/own.py yours.blend [--name "Grom"] [--like smith]
    python scripts/characters/own.py --remove grom

Everything in the file's CHARACTER collection is taken (see kit.py for a file to start from), attached
to the skeleton where it is not yet, and served with the rest; reload the page to see it among the
looks. `--like` names the character whose way of moving and fighting it has (www/cast.js).
"""
import argparse, json, re, sys, tempfile
from pathlib import Path
import numpy as np
from PIL import Image

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from kit import CHARACTERS, run
from parts import pack, two_sided, unpack
import web

OWN = CHARACTERS / "own"
ITEMS = ("sword", "axe", "mug", "shield")
MANY = 40_000


def picture(d, folder, out, name):
    """The images of a material as the pages take them: colour, normal, and roughness with metal."""
    def save(image, file, most, quality):
        w, h = image.size
        k = min(1, most / max(w, h))
        image.convert("RGB").resize((max(1, round(w * k)), max(1, round(h * k))), Image.LANCZOS).save(out / file, quality=quality, subsampling=0)
        return f"own/{file}"

    def srgb(c):
        return int(255 * (12.92 * c if c <= .0031308 else 1.055 * c ** (1 / 2.4) - .055) + .5)

    def load(key):
        if key not in d:
            return None
        with Image.open(folder / d[key]) as i:
            return i.convert("RGB")

    color = load("color_image") or Image.new("RGB", (8, 8), tuple(srgb(min(max(c, 0), 1)) for c in d["color"]))
    o = {"color": [save(color, f"{name}.jpg", 2048, 90)], "normal": None}
    if "normal_image" in d:
        o["normal"] = save(load("normal_image"), f"{name}_n.jpg", 1024, 92)
    r, m = load("roughness_image"), load("metal_image")
    size = (r or m or color).size if r or m else (8, 8)
    channel = lambda i, packed, which, value: (i.convert("RGB").split()[which] if packed else i.convert("L")).resize(size) if i else Image.new("L", size, int(value * 255))
    rough = channel(r, d.get("roughness_image_packed"), 1, d["roughness"])
    # Bare metal shows its surroundings, and the page has none to show: make it part paint.
    metal = channel(m, d.get("metal_image_packed"), 2, d["metal"]).point(lambda x: min(x, 90))
    o["orm"] = save(Image.merge("RGB", (Image.new("L", size, 255), rough, metal)), f"{name}_orm.jpg", 1024, 88)
    return o


def listed():
    f = OWN / "list.json"
    return json.loads(f.read_text(encoding="utf-8")) if f.exists() else []


def publish(all_):
    OWN.mkdir(parents=True, exist_ok=True)
    (OWN / "list.json").write_text(json.dumps(all_), encoding="utf-8")
    if web.SITE.exists():
        web.publish_characters()


def main():
    a = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    a.add_argument("file", nargs="?", type=Path)
    a.add_argument("--name")
    a.add_argument("--like", default="yours")
    a.add_argument("--remove", metavar="NAME")
    a = a.parse_args()
    slug = lambda s: re.sub(r"[^a-z0-9]+", "_", s.lower()).strip("_")
    if a.remove:
        gone = slug(a.remove)
        left = [c for c in listed() if c["id"] != f"own_{gone}"]
        if len(left) == len(listed()):
            sys.exit(f"There is no character {a.remove}. There are: {', '.join(c['label'] for c in listed()) or 'none'}")
        publish(left)
        return print(f"{a.remove} is out of the yard; the Blender file is untouched.")
    if not a.file or not a.file.exists():
        sys.exit("Which Blender file? Make one to start from with: python scripts/characters/kit.py")
    name = a.name or a.file.stem.replace("_", " ").capitalize()
    id = "own_" + slug(name)
    OWN.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory() as folder:
        folder = Path(folder)
        run("own_in_blender.py", folder, file=a.file.resolve())
        d = json.loads((folder / "report.json").read_text())
        if "error" in d:
            sys.exit(f"Not taken: {d['error']}.")
        base, bones, _ = unpack((CHARACTERS / f"{d['body']}_parts.bin").read_bytes())
        materials, parts, triangles = {}, [], 0
        for k, (m, look) in enumerate(d["materials"].items()):
            materials[m] = {"key": f"{id}_{k}", **picture(look, folder, OWN, f"{id}_{k}")}
        lo, hi = np.full(3, 9.0), np.full(3, -9.0)
        for m in d["meshes"]:
            with np.load(folder / m["file"]) as z:
                mesh = {k: z[k] for k in z.files}
            mesh["j"] = np.array([bones.index(b) for b in m["joints"]])[mesh["j"]]
            lo, hi = np.minimum(lo, mesh["p"].min(0)), np.maximum(hi, mesh["p"].max(0))
            triangles += m["triangles"]
            parts.append({"id": f"{id}_{slug(m['object'])}", "material": materials[m["material"]]["key"], "mesh": two_sided(mesh) if m["open"] else mesh, "lined": m["open"]})
    wear = sorted({p["id"] for p in parts})
    parts += [{k: p[k] for k in ("id", "material", "v", "t", "lined")} for p in base if p["id"] in ITEMS]
    (OWN / f"{id}.bin").write_bytes(pack(parts, bones))
    entry = {"id": id, "label": name, "like": a.like, "body": d["body"], "parts": f"own/{id}.bin", "wear": wear, "materials": {m["key"]: {k: m[k] for k in ("color", "normal", "orm")} for m in materials.values()}}
    publish([c for c in listed() if c["id"] != id] + [entry])
    print(f"{name}: {len(d['meshes'])} meshes, {triangles:,} triangles, {len(materials)} materials, {hi[1] - min(lo[1], 0):.2f} m tall.")
    notes = list(d["notes"])
    if triangles > MANY:
        notes.append(f"that is a lot of triangles for a phone; {MANY:,} is a good limit")
    if not 1.2 < hi[1] < 2.6 or lo[1] < -.3:
        notes.append("its size or place looks off: it should stand on the floor at about 1.8 m")
    for n in notes:
        print(f"  note: {n}")
    print("Reload the yard and look under People.")


if __name__ == "__main__":
    main()
