// An artist's animals, each made one of a kind here: its proportions, its coat and its nature. The page
// owns the sliders and the colours; crates/thrum-beast does the rest.
import init, { Paddock } from "./pkg/thrum_web.js";
import { $, button, canvasSize, edges, fail, frames, gestures, obstacle, press, progress, swipes } from "./page.js";
import { LOOKS } from "./looks.js";
import { coatsFor, MARKINGS, TONES } from "./coats.js";
import * as pet from "./pet.js";
import { asMade, DYES, NATURE, nature, pack, SHAPE, shape, unit } from "./pet.js";

const canvas = $("view");
const PLATES = { Stegosaurus: "Plates", Parasaurolophus: "Crest" };
// What may be asked of it: the words, what it is asked, and whether that is a move done once.
const ASKS = [
  [/dead|bang|die/, "die", true, "Play dead"], [/away|leave|avoid|scared/, "shun", false, "Keep away from the ball"], [/ball|play|fetch|chase|catch/, "play", false, "Play with the ball"],
  [/come|here/, "come", false, "Come here"], [/jump|leap|hop/, "jump", true, "Jump"], [/pounce|attack|bite|fight|charge/, "attack", true, "Pounce"],
  [/run|gallop|race|fast/, "run", false, "Run"], [/walk|stroll|slow/, "walk", false, "Walk"], [/eat|graze|food|drink/, "graze", false, "Eat"],
  [/stay|stop|wait|still|sit/, "stay", false, "Stay"], [/like|free|own|wander|go on/, "own", false, "Do as you like"],
];

async function main() {
  const why = obstacle();
  if (why) return fail(why);
  const [list, scene] = await Promise.all([pet.animals(), fetch("scenes/meadow.json").then((r) => r.text()), init()]);
  progress(0.5);
  [canvas.width, canvas.height] = canvasSize(canvas);
  const p = await Paddock.create(canvas, scene, Math.floor(Math.random() * 2 ** 32));
  const known = (id) => pet.known(list, id), fresh = (id) => pet.fresh(list, id), coat = (me) => pet.coat(list, me);

  let me = null, saving = 0, noteTimer = 0;
  const note = (text, ms = 2600) => { $("note").textContent = text; $("note").hidden = false; clearTimeout(noteTimer); noteTimer = setTimeout(() => { $("note").hidden = true; }, ms); };
  const keep = () => { clearTimeout(saving); saving = setTimeout(() => { history.replaceState(null, "", `#${pack(me)}`); pet.keep(me); }, 250); };
  // The last one asked for is the one that comes in, however slowly the others load.
  let asked = 0;
  const enter = async (her) => {
    const turn = ++asked, a = known(her.id), body = await pet.model(a);
    if (turn !== asked) return;
    p.enter(body, JSON.stringify(a), shape(her), coat(her));
    p.set_nature(nature(her));
    me = her;
    keep();
    dressPanel();
  };

  // ---- the panel
  const TABS = ["Coat", "Shape", "Nature", "Ask", "Style"];
  let tab = 0;
  const slide = (label, value, onInput) => {
    const l = document.createElement("label"), i = document.createElement("input");
    l.className = "slide";
    l.append(label, i);
    Object.assign(i, { type: "range", min: 0, max: 1, step: 0.01, value });
    i.oninput = () => onInput(+i.value);
    return l;
  };
  const chips = (items, on, act) => {
    const box = document.createElement("div");
    box.className = "chips";
    box.append(...items.map(([id, label, color]) => {
      const b = button(label, () => { act(id); for (const o of box.children) if (on !== null) o.setAttribute("aria-pressed", String(o === b)); });
      if (color) { const dot = document.createElement("i"); dot.style.background = color; b.className = "dyed"; b.prepend(dot); }
      if (on !== null) b.setAttribute("aria-pressed", String(id === on));
      return b;
    }));
    return box;
  };
  const wear = () => { p.set_coat(coat(me)); keep(); };
  // Shapes are made once a frame at most, however fast the finger.
  let due = false;
  const reshape = () => { if (!due) { due = true; requestAnimationFrame(() => { due = false; p.set_shape(shape(me)); keep(); }); } };
  const fill = () => {
    const sheet = $("sheet"), a = known(me.id), top = sheet.scrollTop;
    if (TABS[tab] === "Shape") {
      sheet.replaceChildren(...SHAPE.flatMap(([label, key, , , has], i) => (has && !has(a) ? [] : [slide(key === "horns" ? PLATES[a.id] ?? label : label, me.at[i], (v) => { me.at[i] = v; reshape(); })])), chips([["own", "As the artist made it"]], null, () => { me.at = fresh(me.id).at; reshape(); fill(); }));
    } else if (TABS[tab] === "Nature") {
      sheet.replaceChildren(...NATURE.map(([label], i) => slide(label, me.nature[i], (v) => { me.nature[i] = v; p.set_nature(nature(me)); keep(); })));
    } else if (TABS[tab] === "Coat") {
      const coats = [{ name: "Artist’s own", ...asMade(a), marking: "none" }, ...coatsFor(a.id)];
      const same = (c) => c.marking === me.marking && ["main", "light", "dark", "mark"].every((r) => c[r] === me.dye[r]);
      const has = ([, r]) => (r === "mark" ? me.marking !== "none" : a.colors[r]);
      sheet.replaceChildren(
        chips(coats.map((c, i) => [i, c.name, c.main]), coats.findIndex(same), (i) => { const { main, light, dark, mark, horn, marking } = coats[i]; me.dye = { main, light, dark, mark, horn: horn ?? asMade(a).horn }; me.marking = marking; wear(); fill(); }),
        chips([...MARKINGS, ...(me.marking === "none" ? [] : [["again", "Fall differently"]])], me.marking, (m) => { if (m === "again") me.seed = (me.seed + 1) % 1000; else me.marking = m; wear(); fill(); }),
        ...DYES.filter(has).map(([label, r]) => {
          const row = document.createElement("div"), dots = document.createElement("div"), all = TONES.includes(me.dye[r]) ? TONES : [me.dye[r], ...TONES];
          row.className = "dye"; dots.className = "scroll";
          dots.append(...all.map((c) => {
            const b = button("", () => { me.dye[r] = c; wear(); for (const o of dots.children) o.setAttribute("aria-pressed", String(o === b)); });
            b.style.background = c;
            b.setAttribute("aria-label", `${label} ${c}`);
            b.setAttribute("aria-pressed", String(c === me.dye[r]));
            return b;
          }));
          swipes(dots);
          row.append(r === "horn" ? PLATES[a.id] ?? label : label, dots);
          requestAnimationFrame(() => edges(dots));
          return row;
        }));
    } else if (TABS[tab] === "Style") {
      sheet.replaceChildren(chips(LOOKS, LOOKS[look][0], (id) => setLook(LOOKS.findIndex(([x]) => x === id))));
    } else {
      const form = document.createElement("form"), text = document.createElement("input"), send = document.createElement("button");
      Object.assign(text, { placeholder: "Tell it something", ariaLabel: "Tell it something", enterKeyHint: "send", autocomplete: "off", maxLength: 120 });
      send.textContent = "Say it";
      form.append(text, send);
      form.onsubmit = (e) => { e.preventDefault(); if (text.value.trim()) tell(text.value); text.blur(); };
      sheet.replaceChildren(form, chips(ASKS.filter(([, what]) => what !== "graze" && what !== "die" || what in a.moves || what === "graze" && "eat" in a.moves).map(([, , , label]) => [label, label]), null, tell));
    }
    sheet.scrollTop = top;
  };
  const tell = (text) => {
    const ask = ASKS.find(([, , , label]) => label === text) ?? ASKS.find(([words]) => words.test(text.toLowerCase()));
    if (!ask) return note("It tilts its head. It knows words like “come”, “run”, “jump”, “stay” and “ball”.", 3600);
    const [, what, once, label] = ask, name = known(me.id).label;
    if (what === "graze" && !("eat" in known(me.id).moves) || !(once ? p.act(what) : p.wish(what))) return note(`The ${name} does not know how to do that.`);
    if (text !== label) note(`It understood: ${label.toLowerCase()}`);
  };
  const open = (i) => {
    tab = i;
    [...$("tabs").children].forEach((b, k) => b.setAttribute("aria-selected", String(k === i)));
    $("tabs").children[i].scrollIntoView({ behavior: "smooth", inline: "center", block: "nearest" });
    $("sheet").scrollTop = 0;
    fill();
  };
  const dressPanel = () => {
    [...$("all").children].forEach((b, i) => b.setAttribute("aria-pressed", String(list[i].id === me.id)));
    $("all").children[list.findIndex((a) => a.id === me.id)].scrollIntoView({ behavior: "smooth", inline: "center", block: "nearest" });
    fill();
    edges($("all"));
    edges($("tabs"));
  };
  $("all").append(...list.map((a) => button(a.label, () => enter(fresh(a.id)).then(() => p.face()))));
  $("tabs").append(...TABS.map((t, i) => { const b = button(t, () => open(i)); b.setAttribute("role", "tab"); b.setAttribute("aria-selected", String(i === tab)); return b; }));
  for (const id of ["all", "tabs"]) swipes($(id));

  // ---- one nobody has seen: a coat that suits it, and every part near what is usual
  const bell = () => (Math.random() + Math.random() + Math.random()) / 1.5 - 1;
  const pick = (x) => x[Math.floor(Math.random() * x.length)];
  press($("surprise"), async () => {
    const her = fresh(pick(list.filter((a) => a.id !== me?.id)).id), a = known(her.id), c = pick(coatsFor(a.id));
    her.at = her.at.map((x) => unit(x + bell() * 0.7));
    her.dye = { main: c.main, light: c.light, dark: c.dark, mark: c.mark, horn: c.horn ?? her.dye.horn };
    her.marking = c.marking;
    her.seed = Math.floor(Math.random() * 1000);
    her.nature = NATURE.map(() => Math.random());
    await enter(her);
    if (me === her) p.face();
  });

  let look = Math.max(0, LOOKS.findIndex(([id]) => id === localStorage.getItem("look")));
  const setLook = (i) => { look = i; p.set_look(LOOKS[i][0]); localStorage.setItem("look", LOOKS[i][0]); };
  setLook(look);
  press($("yard"), () => { pet.keep(me); localStorage.setItem("pet", "yes"); location.href = "play.html"; });
  press($("startle"), () => p.startle());
  press($("share"), async () => {
    const url = `${location.href.split("#")[0]}#${pack(me)}`;
    try { if (navigator.share) await navigator.share({ title: "An animal from Thrum", url }); else { await navigator.clipboard.writeText(url); note("Its link is copied."); } } catch { /* thought better of it */ }
  });
  gestures(canvas, (dx, dy) => p.orbit(-dx * 0.008, dy * 0.006), (f) => p.zoom(f), (x, y) => { p.throw(x, y); $("note").hidden = true; });

  progress(0.8);
  await enter(pet.unpack(list, location.hash.slice(1)) ?? pet.kept(list) ?? fresh("Husky"));
  addEventListener("hashchange", () => { const her = pet.unpack(list, location.hash.slice(1)); if (her && pack(her) !== pack(me)) enter(her); });
  p.face();
  $("cover").hidden = true;
  $("top").hidden = $("panel").hidden = $("mind").hidden = false;
  const layout = () => {
    const r = $("panel").getBoundingClientRect(), beside = r.top < 1, s = document.documentElement.style;
    s.setProperty("--under", beside ? "0px" : `${Math.max(0, innerHeight - r.top - 18)}px`);
    s.setProperty("--beside", beside ? `${Math.max(0, innerWidth - r.left)}px` : "0px");
  };
  addEventListener("resize", layout);
  layout();
  dressPanel();
  let mind = "";
  frames(canvas, p, (dt) => {
    p.frame(dt);
    const m = p.mood();
    if (m !== mind) { mind = m; $("mind").textContent = m[0].toUpperCase() + m.slice(1); }
  });
  note("Tap the grass to throw a ball.", 5000);
  window.paddock = { p, list, enter, fresh, coatsFor, me: () => me }; // for trying things from the browser's console
}

main().catch((e) => { console.error(e); fail(`Could not start: ${e.message || e}`); });
