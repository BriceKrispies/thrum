// Coats that suit an animal: colours real ones have, and a few that no animal has but might.
// Each: name, coat, belly, dark parts (mane, stockings), marking, its colour, and horns if they change.
const DOGS = [
  ["Timber", "#8a7a66", "#d8cdb8", "#4a4138", "saddle", "#4d453c"],
  ["Snow", "#e6e3da", "#f5f3ec", "#b9b4a8", "none", "#b9b4a8"],
  ["Red", "#a4552a", "#ecdcc0", "#3a2a20", "none", "#3a2a20"],
  ["Black and tan", "#2f2c2a", "#a9703a", "#26231f", "none", "#a9703a"],
  ["Brindle", "#8c6238", "#c9a878", "#33271c", "stripes", "#3b2c20"],
  ["Pied", "#efe9dc", "#f6f2e8", "#4b3a2b", "patches", "#5a4230"],
  ["Merle", "#8d95a0", "#e4e2da", "#3c4048", "patches", "#434852"],
  ["White socks", "#6b4a30", "#e9dcc4", "#3d2c1f", "socks", "#ece4d4"],
];
const HOOFED = [
  ["Bay", "#7a4526", "#a8713f", "#241b16", "socks", "#241b16"],
  ["Palomino", "#c99a55", "#e6cc98", "#efe3c8", "none", "#efe3c8"],
  ["Dapple", "#8f9296", "#c4c5c4", "#4a4c50", "spots", "#c9cbcb"],
  ["Pinto", "#efe8da", "#f4efe4", "#5b3a24", "patches", "#74472a"],
  ["Zebra", "#ebe6da", "#f3efe6", "#25221f", "stripes", "#2a2724"],
  ["Fawn", "#a9713f", "#e8d8ba", "#5b3d25", "spots", "#efe2c8"],
  ["Soot", "#34312f", "#5a5450", "#1f1d1c", "none", "#1f1d1c"],
  ["Cream", "#ddcfb2", "#f0e8d6", "#a88f68", "mask", "#7b6040"],
];
const DINOSAURS = [
  ["Moss", "#5d6b3a", "#b6ab74", "#3b4427", "stripes", "#39432a", "#a8925c"],
  ["Sandstone", "#b08a56", "#e0cb9c", "#6d4f30", "stripes", "#7a5534", "#6d4f30"],
  ["Rust", "#8f4126", "#d9a872", "#4a2519", "saddle", "#4c281c", "#d8c08c"],
  ["Slate", "#4f5f6b", "#a9b3b0", "#2e3940", "spots", "#8fa0a3", "#c9c3ae"],
  ["Tiger", "#b8672a", "#e6cfa0", "#2c211a", "stripes", "#2e231c", "#e0d2ac"],
  ["Bone", "#cfc4a8", "#ebe4d0", "#85775c", "saddle", "#7f6f55", "#5b4d3a"],
  ["Lagoon", "#2f6a68", "#c8c79a", "#1c4244", "mask", "#c0653a", "#d99a4e"],
];
const STRANGE = [
  ["Frost", "#9db9c9", "#e4eef0", "#54758c", "saddle", "#54758c", "#dfeef2"],
  ["Ember", "#3a2f30", "#6e4238", "#2b2324", "stripes", "#a8512c", "#c98440"],
  ["Moonlit", "#3f4668", "#b9bcd0", "#262b45", "spots", "#c3c7dc", "#cfcfe0"],
  ["Verdigris", "#4f8a78", "#d3c08a", "#7a5230", "patches", "#8b5e36", "#c08a4a"],
];
const KIN = { Wolf: DOGS, Fox: DOGS, Husky: DOGS, Shiba: DOGS, Deer: HOOFED, Bull: HOOFED, Horse: HOOFED, Donkey: HOOFED, Alpaca: HOOFED };

export const coatsFor = (id) => [...(KIN[id] ?? DINOSAURS), ...STRANGE].map(([name, main, light, dark, marking, mark, horn]) => ({ name, main, light, dark, marking, mark, horn }));
export const MARKINGS = [["none", "Plain"], ["stripes", "Stripes"], ["spots", "Spots"], ["patches", "Patches"], ["saddle", "Dark back"], ["socks", "Socks"], ["mask", "Mask"]];
export const TONES = ["#efe9dc", "#ddcfb2", "#c99a55", "#a9713f", "#8f4126", "#6b4a30", "#3d2c1f", "#2a2826", "#5a5f66", "#8f9296", "#c4c5c4", "#5d6b3a", "#2f6a68", "#4f5f6b", "#3f4668", "#c4552a"];
