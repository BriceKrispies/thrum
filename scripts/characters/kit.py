"""Make the Blender file to start a character of one's own from: the skeleton with every move on it, a
finished character to change or replace, and instructions.

    python scripts/characters/kit.py [male|female]     writes out/kit/character_<body>.blend

It uses the files prepare.py made in out/characters. own.py takes the result into the yard.
"""
import glob, os, subprocess, sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
CHARACTERS = ROOT / "out" / "characters"


def blender():
    """THRUM_BLENDER, or a 4.x in the tools folder."""
    found = [os.environ.get("THRUM_BLENDER"), *sorted(glob.glob(str(Path.home() / "tools" / "blender-4*" / "blender.exe")), reverse=True)]
    exe = next((f for f in found if f and Path(f).exists()), None)
    if not exe:
        sys.exit("No Blender found: set THRUM_BLENDER to blender.exe (version 4.2 or later).")
    return exe


def run(script, *args, file=None):
    """Run a script in Blender without its window; its output is shown only if it fails."""
    command = [blender(), "--background", *([str(file)] if file else ["--factory-startup"]), "--python-exit-code", "1", "--python", str(Path(__file__).with_name(script)), "--", *map(str, args)]
    r = subprocess.run(command, capture_output=True, text=True, encoding="utf-8", errors="replace")
    if r.returncode:
        sys.exit(f"Blender could not do it:\n{r.stdout[-3000:]}\n{r.stderr[-3000:]}")
    return r.stdout


if __name__ == "__main__":
    body = sys.argv[1] if len(sys.argv) > 1 else "male"
    out = ROOT / "out" / "kit" / f"character_{body}.blend"
    if out.exists() and "--again" not in sys.argv:
        sys.exit(f"{out} is there already; add --again to make it afresh, which loses changes made in it.")
    print(next(l for l in run("kit_in_blender.py", body, CHARACTERS, out).splitlines() if l.startswith("KIT"))[4:])
