// An animal of one's own, as the pages have it: which of the artist's it is, where its sliders are, its
// coat and its nature. All of it fits in a link, and the last one made is kept for every page to use.
import { fetched } from "./page.js";
import { MARKINGS } from "./coats.js";

// A slider: what it is called, what it is, from and to (1 is as the artist made it), and who has one.
export const SHAPE = [["Size", "size", 0.6, 1.5], ["Legs", "legs", 0.8, 1.35], ["Girth", "girth", 0.85, 1.3], ["Head", "head", 0.8, 1.4], ["Neck", "neck", 0.8, 1.35], ["Ears", "ears", 0.6, 1.7, (a) => a.ears], ["Tail", "tail", 0.6, 1.5], ["Horns", "horns", 0.5, 1.7, (a) => a.colors.horn]];
export const NATURE = [["Lively", "lively"], ["Playful", "playful"], ["Bold", "bold"]];
export const DYES = [["Coat", "main"], ["Belly", "light"], ["Dark", "dark"], ["Marks", "mark"], ["Horns", "horn"]];
export const unit = (x) => Math.min(1, Math.max(0, x));
export const rgb = (hex) => [1, 3, 5].map((i) => { const c = parseInt(hex.slice(i, i + 2), 16) / 255; return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4; });
// The light of the scene is strong: a colour as it looks on a button would come out as bright plastic
// on an animal, so it goes on darker and a little greyer, about where the artist has theirs.
export const linear = (hex) => { const c = rgb(hex), grey = 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]; return c.map((x) => (x * 0.72 + grey * 0.28) * 0.46 + 0.008); };
export const hexed = (rgb) => `#${rgb.map((c) => Math.round(unit(c <= 0.0031308 ? c * 12.92 : 1.055 * c ** (1 / 2.4) - 0.055) * 255).toString(16).padStart(2, "0")).join("")}`;
export const two = (x) => Math.round(x * 99).toString().padStart(2, "0");

export const known = (list, id) => list.find((a) => a.id === id);
export const animals = () => fetch("animals/list.json").then((r) => r.json());
const files = new Map();
export const model = (a) => { if (!files.has(a.id)) files.set(a.id, fetched(`animals/${a.file}`)); return files.get(a.id); };

export const asMade = (a) => Object.fromEntries(DYES.map(([, r]) => [r, hexed(a.colors[r] ?? a.colors.dark ?? a.colors.light ?? a.colors.main)]));
export const fresh = (list, id) => ({ id, at: SHAPE.map(([, , lo, hi]) => (1 - lo) / (hi - lo)), dye: asMade(known(list, id)), marking: "none", seed: 1, nature: [0.5, 0.6, 0.5] });
export const shape = (me) => JSON.stringify(Object.fromEntries(SHAPE.map(([, key, lo, hi], i) => [key, lo + (hi - lo) * me.at[i]])));
export const coat = (list, me) => {
  const { mark, ...parts } = me.dye, a = known(list, me.id), own = asMade(a);
  // What the page has not changed keeps the artist's own colour to the last digit.
  return JSON.stringify({ colors: Object.fromEntries(Object.entries(parts).filter(([r, c]) => c !== own[r]).map(([r, c]) => [r, linear(c)])), marking: me.marking, mark: linear(mark), seed: me.seed });
};
export const nature = (me) => JSON.stringify(Object.fromEntries(NATURE.map(([, key], i) => [key, me.nature[i]])));
export const pack = (me) => [me.id, me.at.map(two).join(""), DYES.map(([, r]) => me.dye[r].slice(1)).join(""), MARKINGS.findIndex(([m]) => m === me.marking), me.seed, me.nature.map(two).join("")].join("-");
export const unpack = (list, text) => {
  const [id, at, dye, marking, seed, nat] = text.split("-");
  if (!known(list, id) || !new RegExp(`^\\d{${SHAPE.length * 2}}$`).test(at) || !new RegExp(`^[0-9a-f]{${DYES.length * 6}}$`).test(dye) || !MARKINGS[marking] || !/^\d{1,4}$/.test(seed) || !new RegExp(`^\\d{${NATURE.length * 2}}$`).test(nat)) return null;
  const pairs = (s) => s.match(/../g).map((x) => x / 99);
  return { id, at: pairs(at), dye: Object.fromEntries(DYES.map(([, r], i) => [r, `#${dye.slice(i * 6, i * 6 + 6)}`])), marking: MARKINGS[marking][0], seed: +seed, nature: pairs(nat) };
};

export const keep = (me) => localStorage.setItem("animal", pack(me));
export const kept = (list) => unpack(list, localStorage.getItem("animal") ?? "");
