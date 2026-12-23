// The characters that can play anyone in a scene. A character is a look, how it stands and gets
// about, and its own animation for each thing an actor may do. The scene only ever says "attack" or
// "sit"; add a character here and it can take any part.
import { outfit, PLAIN, saved } from "./look.js";

// Animations by what they are for. `chop: "chop_tree"` and the like name clips in the manifest.
// `attack` is a chain: pressed again in time, it goes on to the next swing. Each is a clip and the
// seconds into it when the blow has landed, from where the next one, a roll or a step may follow.
const SWORD = [["slash_1", 0.45], ["slash_2", 0.53], ["slash_3", 1.1]];
const USUAL = {
  stand: "idle", walk: "walk", run: "jog", top: 5,
  attack: SWORD,
  moves: { roll: "roll", talk: "talk", sit: "sit", chop: "chop_tree", train: "sword_combo", browse: "arms_folded", repair: "fix", watch: "arms_folded" },
};
const villager = { ...outfit("peasant"), hood: false };

export const CAST = {
  yours: { label: "Your look", wear: () => saved() },
  hunter: { label: "Hunter", wear: () => ({ ...PLAIN, hood: true, beard: true }) },
  scout: { label: "Scout", wear: () => ({ ...PLAIN, body: "female", ranger: 2, hair: 1, hairTint: "Red", skin: "Olive" }), attack: [...SWORD.slice(0, 2), ["sword_dash", 0.75]], moves: { watch: "sword_ready" } },
  farmer: { label: "Farmer", wear: () => ({ ...PLAIN, ...villager, body: "female", peasant: 2, hair: 0, hairTint: "Blond", skin: "Pale" }), attack: [["jab", 0.4], ["cross", 0.45], ["hook", 0.5]], moves: { train: "hook", sit: "sit_and_talk" }, top: 4.4 },
  smith: { label: "Smith", wear: () => ({ ...PLAIN, ...villager, hair: 1, beard: true, hairTint: "Black", skin: "Brown", bracers: true }), attack: SWORD, holds: "axe", moves: { train: "cross" }, top: 4.2 },
  thief: { label: "Thief", wear: () => ({ ...PLAIN, ranger: 1, hood: true, shoulder: false, skin: "Pale" }), stand: "crouch", walk: "crouch_walk", moves: { watch: "crouch", browse: "crouch" } },
  zombie: { label: "Zombie", wear: () => ({ ...PLAIN, ...villager, peasant: 1, hair: 0, hairTint: "Grey", skin: "Undead" }), stand: "zombie", walk: "zombie_walk", run: "zombie_walk", top: 1.5,
    attack: [["zombie_claw", 0.95]], moves: { train: "zombie_claw", talk: "zombie", watch: "zombie", browse: "zombie" } },
};

// Characters of one's own (scripts/characters/own.py): a mesh from Blender that moves like one of these.
export function addOwn(list) {
  for (const own of list) {
    const { label, wear, ...ways } = CAST[own.like] ?? CAST.yours;
    CAST[own.id] = { ...ways, label: own.label, own };
  }
}

// A character as the scene takes it, given its body's list of clips and the texture for each material.
export function character(id, items, body, parts, paint) {
  const c = CAST[id];
  const clip = (name) => { const m = items.find((x) => x.id === name); if (!m) throw new Error(`${id}: no clip ${name}`); return m; };
  const move = (name) => { const m = clip(name); return { clip: m.id, enter: m.enter?.id, exit: m.exit?.id, travel: m.travel ?? [], seamless: !!m.loop, items: m.items.filter((i) => i !== "chair") }; };
  const gait = (name) => ({ clip: clip(name).id, speed: clip(name).speed });
  const moves = Object.fromEntries(Object.entries({ ...USUAL.moves, ...c.moves }).map(([k, v]) => [k, move(v)]));
  // Further swings are moves of their own, each naming the one after it.
  const nth = (i) => (i ? `attack ${i + 1}` : "attack");
  (c.attack ?? USUAL.attack).forEach(([name, open], i, all) => {
    const m = move(name);
    moves[nth(i)] = { ...m, open, next: i + 1 < all.length ? nth(i + 1) : undefined, items: c.holds && m.items.length ? [c.holds] : m.items };
  });
  // A roll is over once back on the feet.
  moves.roll.open = 0.95;
  return JSON.stringify({ body, wear: parts, paint, top: c.top ?? USUAL.top, stand: clip(c.stand ?? USUAL.stand).id, walk: gait(c.walk ?? USUAL.walk), run: gait(c.run ?? USUAL.run), moves });
}
