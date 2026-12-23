// What a human can look like, and what that takes: used by the wardrobe and by the scene.

export const HAIR = { hair_simpleparted: "Short parted", hair_buzzed: "Buzzed", hair_buzzedfemale: "Buzzed", hair_long: "Long", hair_buns: "Buns" };
export const HAIR_TINT = { Brown: [0.45, 0.29, 0.18], Black: [0.16, 0.14, 0.14], Blond: [0.95, 0.76, 0.42], Red: [0.8, 0.32, 0.14], Grey: [0.72, 0.72, 0.74], Blue: [0.22, 0.4, 0.75] };
export const SKIN_TINT = { Pale: [1.12, 1.16, 1.2], Tan: [1, 1, 1], Olive: [0.86, 0.86, 0.78], Brown: [0.66, 0.6, 0.56], Dark: [0.44, 0.38, 0.36] };
// Not offered in the wardrobe.
const UNWELL = { Undead: [0.5, 0.78, 0.5] };
export const CLOTH = { peasant: { Brown: "#5a3d22", Moss: "#5a5a3c", "Blue & cream": "#33566b" }, ranger: { Green: "#3f7d2c", Black: "#2c2a30", Gold: "#9c7a1e" } };
const EXTRAS = ["hood", "belts", "bracers", "kneepads", "shoulder"];

export const outfit = (k) => ({ top: k, arms: k, legs: k, feet: k, belts: k === "ranger", bracers: k === "ranger", kneepads: k === "ranger", shoulder: k === "ranger" });
export const PLAIN = { body: "male", ...outfit("ranger"), hood: false, hair: 0, beard: false, hairTint: "Brown", skin: "Tan", peasant: 0, ranger: 0, holding: "auto" };

// The look made in the wardrobe, kept on this phone between visits.
export const saved = () => ({ ...PLAIN, ...JSON.parse(localStorage.getItem("wear") || "{}") });
export const save = (wear) => localStorage.setItem("wear", JSON.stringify(wear));

export const hairs = (body) => body.hair.filter((h) => h !== "hair_beard");

// The parts to put on for a look.
export function partsOf(wear, body) {
  const w = ["skin", "eyes", "brows", `${wear.top}_body`, `${wear.arms}_arms`, `${wear.legs}_legs`, `${wear.feet}_feet`];
  for (const extra of EXTRAS) if (wear[extra]) w.push(`ranger_${extra}`);
  if (!wear.hood) w.push(hairs(body)[wear.hair] ?? body.hair[0]);
  if (wear.beard && body.id === "male") w.push("hair_beard");
  return w;
}

// Each material with which of its colour schemes to use, and a tint.
export function paintsOf(wear, bodyId) {
  const plain = [1, 1, 1], hair = HAIR_TINT[wear.hairTint];
  return [
    ["ranger", wear.ranger, plain], ["peasant", wear.peasant, plain], [`skin_${bodyId}`, 0, SKIN_TINT[wear.skin] ?? UNWELL[wear.skin]], ["eyes", 0, plain],
    ["hair_1", 0, hair], ["hair_2", 0, hair], ["trim_props", 0, plain], ["trim_metal", 0, plain], ["trim_furniture", 0, plain],
  ];
}
