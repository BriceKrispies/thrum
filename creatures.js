// Grow a creature. This page owns the sliders, the colours and the words; the creature itself (body,
// bones, skin, mind and gait) is made from the numbers by crates/thrum-web/src/nursery.rs.
import init, { Nursery } from "./pkg/thrum_creatures.js";
import { $, button, canvasSize, edges, fail, frames, obstacle, press, progress, swipes } from "./page.js";

const canvas = $("view");

// A slider: its name, the numbers it moves, and from where to where. `by` multiplies what they start
// out as, for several that belong together.
const to = (label, paths, lo, hi) => ({ label, paths: paths.split(" "), lo, hi });
const by = (label, paths, lo, hi) => ({ label, paths: paths.split(" "), lo, hi, times: true });
const EYES = [to("Size", "eye.size", 0.016, 0.044), to("Apart", "eye.spacing", 0.3, 0.72), to("Height", "eye.height", -0.12, 0.45), to("Pupils", "eye.pupil", 0.25, 0.85), to("Sleepy", "eye.lid", 0, 0.55)];
const KINDS = {
  bird: {
    file: "quill", name: "Bird",
    shape: {
      Body: [to("Length", "torso.length", 0.09, 0.24), to("Width", "torso.width", 0.13, 0.29), to("Depth", "torso.height", 0.12, 0.27), to("Belly", "torso.belly", 0.8, 1.55), to("Upright", "torso.pitch_deg", 52, 88)],
      Head: [to("Size", "head.size", 0.065, 0.14), to("Width", "head.width", 0.85, 1.4), to("Beak", "snout.length", 0.015, 0.09), to("Beak width", "snout.width", 0.22, 0.7), to("Neck", "neck.length", 0.01, 0.15)],
      Eyes: EYES,
      Legs: [by("Length", "leg.upper leg.lower", 0.75, 2.3), to("Thickness", "leg.thickness", 0.022, 0.05), by("Feet", "leg.foot leg.paw", 0.75, 1.6), to("Apart", "leg.at_side", 0.35, 0.9)],
      Arms: [by("Length", "arm.upper arm.lower", 0.7, 2.1), by("Thickness", "arm.thickness arm.hand", 0.75, 1.7), to("Raised", "arm.hang_deg", 8, 85)],
      Crest: [by("Crest", "crest.ry crest.rz", 0.5, 2.2), by("Back crest", "crest_back.ry crest_back.rz", 0.5, 2.2), to("Ears", "ear.length", 0.025, 0.16), to("Ears droop", "ear.splay_deg", 15, 150)],
      Tail: [to("Length", "tail.length", 0.03, 0.3), by("Thickness", "tail.base tail.tip", 0.7, 1.6), to("Curl", "tail.curl_deg", -40, 170), to("Tuft", "tail.tuft", 0, 0.06)],
    },
    // Which colours go together: each is found by one place that has it.
    dyes: { Body: "surfaces.body", Belly: "layers.belly", Crest: "surfaces.crest", Beak: "surfaces.beak", Trim: "layers.hands", Eyes: "eye.iris" },
  },
  puppy: {
    file: "tansy_parts", name: "Puppy",
    shape: {
      Body: [to("Length", "torso.length", 0.13, 0.36), to("Width", "torso.width", 0.12, 0.24), to("Depth", "torso.height", 0.13, 0.25), to("Belly", "torso.belly", 0.8, 1.5), by("Ruff", "ruff.rx ruff.ry ruff.rz", 0.6, 1.5)],
      Head: [to("Size", "head.size", 0.08, 0.16), to("Width", "head.width", 0.85, 1.35), to("Muzzle", "snout.length", 0.02, 0.11), to("Muzzle width", "snout.width", 0.32, 0.8), to("Neck", "neck.length", 0.02, 0.16)],
      Eyes: EYES,
      Ears: [to("Length", "ear.length", 0.05, 0.24), to("Width", "ear.width", 0.035, 0.11), to("Droop", "ear.splay_deg", 10, 165), to("Height", "ear.up", 0.1, 0.8)],
      Legs: [by("Length", "leg_front.upper leg_front.lower leg_hind.upper leg_hind.lower", 0.75, 2.1), by("Thickness", "leg_front.thickness leg_hind.thickness", 0.75, 1.4), by("Paws", "leg_front.paw leg_hind.paw leg_front.foot leg_hind.foot", 0.75, 1.4)],
      Tail: [to("Length", "tail.length", 0.05, 0.34), by("Thickness", "tail.base tail.tip", 0.6, 1.5), to("Raised", "tail.lift_deg", -20, 95), to("Curl", "tail.curl_deg", -60, 170), to("Tuft", "tail.tuft", 0, 0.1)],
    },
    dyes: { Coat: "surfaces.body", Light: "surfaces.cream", Ears: "surfaces.ear", Spots: "layers.saddle_a", Eyes: "eye.iris" },
  },
};
const NATURE = [["Curious", "curiosity"], ["Careful", "caution"], ["Friendly", "sociability"], ["Lively", "energy"], ["Confident", "confidence"], ["Excitable", "excitability"]];
const COATS = ["#dc6e14", "#2e9494", "#c43d2f", "#e3a21a", "#5c8f3a", "#3f6fb5", "#7b55a8", "#d4708f", "#8a5a33", "#4a4a52", "#f0dcbf", "#f7f3ea"];
const IRISES = ["#c98a1a", "#d9601c", "#8a5a33", "#5c8f3a", "#2e9494", "#3f7fc5", "#8a5fc0", "#c43d2f"];
const PHRASES = ["Come here", "Play with the ball", "Sneak up on the ball", "Run away from the ball", "Jump", "Run", "Wander", "Sit", "Calm down"];
const MIND = { idle: "Taking it easy", observe: "Watching", approach: "Going for a closer look", investigate: "Having a good sniff", retreat: "Backing off", flee: "Running for it", rest: "Having a rest", wander: "Wandering", travel: "Doing as it was told", backflip: "Showing off" };

const rgb = (hex) => [1, 3, 5].map((i) => parseInt(hex.slice(i, i + 2), 16) / 255);
const hex = (c) => `#${c.map((x) => Math.round(Math.min(1, Math.max(0, x)) * 255).toString(16).padStart(2, "0")).join("")}`;
const hsl = (h, s, l) => { const a = s * Math.min(l, 1 - l); const f = (n) => { const k = (n + h / 30) % 12; return l - a * Math.max(-1, Math.min(k - 3, 9 - k, 1)); }; return hex([f(0), f(8), f(4)]); };
const clone = (x) => JSON.parse(JSON.stringify(x));

async function main() {
  const why = obstacle();
  if (why) return fail(why);
  progress(0.2);
  const [birdDef, puppyDef] = await Promise.all(Object.values(KINDS).map((k) => fetch(`creatures/${k.file}.json`).then((r) => r.json())).concat(init()));
  const START = { bird: birdDef, puppy: puppyDef };
  progress(0.7);
  [canvas.width, canvas.height] = canvasSize(canvas);
  const n = await Nursery.create(canvas);

  // ---- a creature as this page has it: its kind, where its sliders are (0 to 1), its colours and nature
  const part = (def, path) => { const [p, key] = path.split("."); return [def.morphology.parts.find((x) => x.id === p).params, key]; };
  const sliders = (kind) => Object.values(KINDS[kind].shape).flat();
  const place = (def, path) => { const [where, id] = path.split("."); return where === "surfaces" ? def.materials.surfaces[id] : where === "eye" ? def.materials.eye : def.materials.layers.find((l) => l.id === id); };
  const colorOf = (def, path) => { const p = place(def, path); return path.startsWith("eye") ? p.iris : p.color; };
  const fresh = (kind) => {
    const def = START[kind];
    return {
      kind,
      at: sliders(kind).map((s) => { const [p, key] = part(def, s.paths[0]); const v = s.times ? 1 : p[key] ?? s.lo; return Math.min(1, Math.max(0, (v - s.lo) / (s.hi - s.lo))); }),
      dye: Object.values(KINDS[kind].dyes).map((path) => hex(colorOf(def, path))),
      nature: NATURE.map(([, key]) => def.personality[key]),
    };
  };
  // Its definition in full, which is all the engine is given.
  const written = (me, rough = false) => {
    const from = START[me.kind], def = clone(from);
    if (rough) def.morphology.cell_size = 0.007;
    sliders(me.kind).forEach((s, i) => {
      const v = s.lo + (s.hi - s.lo) * me.at[i];
      for (const path of s.paths) { const [p, key] = part(def, path); p[key] = s.times ? p[key] * v : v; }
    });
    // A dye goes everywhere its colour was.
    Object.values(KINDS[me.kind].dyes).forEach((path, i) => {
      const was = String(colorOf(from, path)), now = rgb(me.dye[i]);
      if (path.startsWith("eye")) { def.materials.eye.iris = now; return; }
      for (const [id, x] of Object.entries(from.materials.surfaces)) if (String(x.color) === was) def.materials.surfaces[id].color = now;
      from.materials.layers.forEach((l, k) => { if (String(l.color) === was) def.materials.layers[k].color = now; });
    });
    NATURE.forEach(([, key], i) => { def.personality[key] = me.nature[i]; });
    return JSON.stringify(def);
  };

  // ---- its link: everything about it fits in the address
  const pack = (me) => [me.kind, me.at.map((x) => Math.round(x * 99).toString().padStart(2, "0")).join(""), me.dye.map((c) => c.slice(1)).join(""), me.nature.map((x) => Math.round(x * 99).toString().padStart(2, "0")).join("")].join("-");
  const unpack = (text) => {
    const [kind, at, dye, nature] = text.split("-");
    if (!KINDS[kind] || !/^\d+$/.test(at + nature) || !/^[0-9a-f]+$/.test(dye)) return null;
    const pairs = (s) => s.match(/../g).map((x) => x / 99), me = fresh(kind), her = { kind, at: pairs(at), dye: dye.match(/.{6}/g).map((x) => `#${x}`), nature: pairs(nature) };
    return ["at", "dye", "nature"].every((k) => her[k].length === me[k].length) ? her : null;
  };

  // ---- bringing changes about
  let me = null, noteTimer = 0;
  const note = (text, ms = 2600) => { $("note").textContent = text; $("note").hidden = !text; clearTimeout(noteTimer); if (text) noteTimer = setTimeout(() => { $("note").hidden = true; }, ms); };
  const keep = () => { history.replaceState(null, "", `#${pack(me)}`); localStorage.setItem("creature", pack(me)); };
  // Bodies are grown on another thread, one at a time.
  const worker = new Worker(new URL("./creatures.worker.js", import.meta.url), { type: "module" });
  const grown = (text) => new Promise((done, not) => {
    worker.onmessage = ({ data }) => (data.wrong ? not(data.wrong) : done(data.body));
    worker.onerror = (e) => not(e.message || "the workshop did not open");
    worker.postMessage(text);
  });
  // `aim` is what the sliders say; `me` is what is walking about, a moment behind. While a slider moves
  // the body is made a little coarser, and properly once it rests.
  let aim = null, took = 0, rough = false, busy = false, resting = 0;
  const same = (a, b) => a.kind === b.kind && String(a.at) === String(b.at);
  const tend = async () => {
    if (busy) return;
    busy = true;
    try {
      while (aim !== me) {
        const next = aim, t = performance.now();
        let wrong = "";
        if (me && !rough && same(next, me)) wrong = n.change(written(next));
        else {
          const text = written(next, rough);
          try { wrong = n.become_(text, await grown(text)); } catch (e) { wrong = String(e); }
          took = performance.now() - t;
        }
        if (wrong) {
          console.log(wrong);
          if (!me) throw new Error(wrong);
          if (aim === next) { aim = me; note("That would not hold together."); fill(); }
          continue;
        }
        me = next;
        keep();
      }
    } finally { busy = false; }
  };
  const edit = (f, sliding = false) => {
    aim = clone(aim);
    f(aim);
    rough ||= sliding;
    if (sliding) { clearTimeout(resting); resting = setTimeout(properly, 260); }
    tend();
  };
  const properly = () => { if (busy) { resting = setTimeout(properly, 120); return; } rough = false; aim = clone(me); tend(); };
  const hatch = async (her) => { clearTimeout(resting); rough = false; aim = her; if (busy) { while (busy) await new Promise((r) => setTimeout(r, 30)); } await tend(); return me === her; };

  // ---- the panel
  let tab = 0;
  const pages = () => [...Object.keys(KINDS[aim.kind].shape), "Colours", "Nature", "Talk"];
  const slide = (label, value, onInput) => {
    const l = document.createElement("label"), i = document.createElement("input");
    l.className = "slide";
    l.append(label, i);
    Object.assign(i, { type: "range", min: 0, max: 1, step: 0.01, value });
    i.oninput = () => onInput(+i.value);
    return l;
  };
  const fill = () => {
    const name = pages()[tab], sheet = $("sheet"), kind = KINDS[aim.kind];
    if (kind.shape[name]) {
      const all = sliders(aim.kind);
      sheet.replaceChildren(...kind.shape[name].map((s) => { const i = all.indexOf(s); return slide(s.label, aim.at[i], (v) => edit((x) => { x.at[i] = v; }, true)); }));
    } else if (name === "Nature") {
      sheet.replaceChildren(...NATURE.map(([label], i) => slide(label, aim.nature[i], (v) => edit((x) => { x.nature[i] = v; }))));
    } else if (name === "Colours") {
      sheet.replaceChildren(...Object.keys(kind.dyes).map((label, i) => {
        const row = document.createElement("div"), dots = document.createElement("div");
        row.className = "dye"; dots.className = "scroll";
        const set = label === "Eyes" ? IRISES : COATS, all = set.includes(aim.dye[i]) ? set : [aim.dye[i], ...set];
        dots.append(...all.map((c) => {
          const b = button("", () => { edit((x) => { x.dye[i] = c; }); for (const o of dots.children) o.setAttribute("aria-pressed", String(o === b)); });
          b.style.background = c;
          b.setAttribute("aria-label", `${label} ${c}`);
          b.setAttribute("aria-pressed", String(c === aim.dye[i]));
          return b;
        }));
        swipes(dots);
        row.append(label, dots);
        requestAnimationFrame(() => edges(dots));
        return row;
      }));
    } else {
      const form = document.createElement("form"), text = document.createElement("input"), chips = document.createElement("div");
      Object.assign(text, { placeholder: "Tell it something", ariaLabel: "Tell it something", enterKeyHint: "send", autocomplete: "off", maxLength: 120 });
      const send = document.createElement("button");
      send.textContent = "Say it";
      form.append(text, send);
      form.onsubmit = (e) => { e.preventDefault(); if (text.value.trim()) tell(text.value); text.blur(); };
      chips.className = "say";
      chips.append(...PHRASES.map((p) => button(p, () => tell(p))), button("Do as you like", () => { n.let_be(); note("It is its own creature again."); }));
      sheet.replaceChildren(form, chips);
    }
    sheet.scrollTop = 0;
  };
  const tell = (text) => {
    try { note(`It understood: ${n.tell(text)}`); } catch (e) { note(/needs a target|there is no/.test(e) ? `It wonders what you mean: ${e}.` : "It tilts its head. Try “come here” or “sneak up on the ball”.", 3600); }
  };
  const open = (i) => {
    tab = i;
    [...$("tabs").children].forEach((b, k) => b.setAttribute("aria-selected", String(k === i)));
    $("tabs").children[i].scrollIntoView({ behavior: "smooth", inline: "center", block: "nearest" });
    fill();
  };
  const dressPanel = () => {
    const name = pages()[tab];
    $("tabs").replaceChildren(...pages().map((p, i) => { const b = button(p, () => open(i)); b.setAttribute("role", "tab"); return b; }));
    for (const k of ["bird", "puppy"]) $(k).setAttribute("aria-pressed", String(k === aim.kind));
    open(Math.max(0, pages().indexOf(name)));
    edges($("tabs"));
  };
  swipes($("tabs"));
  for (const k of ["bird", "puppy"]) press($(k), () => { if (aim.kind !== k) { const page = pages()[tab]; hatch(fresh(k)); tab = Math.max(0, pages().indexOf(page)); dressPanel(); } });

  // ---- a creature nobody has seen: every number a throw around what is usual, colours that go together
  const bell = () => (Math.random() + Math.random() + Math.random()) / 1.5 - 1;
  const surprise = async () => {
    const kind = Math.random() < 0.5 ? "bird" : "puppy", base = fresh(kind);
    const h = Math.random() * 360, turn = [28, 150, 180, 210, -32][Math.floor(Math.random() * 5)], bold = 0.45 + Math.random() * 0.35;
    const coat = hsl(h, bold, 0.36 + Math.random() * 0.22), light = hsl(h + 20, 0.35, 0.86 + Math.random() * 0.08), other = hsl(h + turn, 0.62, 0.42 + Math.random() * 0.16), deep = hsl(h, bold, 0.24), iris = hsl(h + turn + 20, 0.75, 0.46);
    const dye = kind === "bird" ? [coat, light, other, hsl(38 + bell() * 22, 0.85, 0.54), deep, iris] : [coat, light, Math.random() < 0.5 ? deep : other, deep, iris];
    // The wilder it is the likelier it falls apart, so each try is a little tamer.
    for (let wild = 1; wild > 0.1; wild *= 0.8) {
      const her = { kind, dye, at: base.at.map((x) => Math.min(1, Math.max(0, x + bell() * 0.85 * wild))), nature: NATURE.map(() => Math.random()) };
      const text = written(her);
      while (busy) await new Promise((r) => setTimeout(r, 30));
      busy = true;
      let body = null;
      try { body = await grown(text); } catch (e) { console.log(String(e)); } finally { busy = false; }
      if (!body || n.become_(text, body)) continue;
      clearTimeout(resting);
      rough = false;
      me = aim = her;
      n.face();
      keep();
      dressPanel();
      return;
    }
  };
  let throwing = false;
  press($("surprise"), async () => { if (throwing) return; throwing = true; try { await surprise(); } finally { throwing = false; } });
  press($("startle"), () => n.startle());
  press($("share"), async () => {
    const url = location.href;
    try { if (navigator.share) await navigator.share({ title: "A creature from Thrum", url }); else { await navigator.clipboard.writeText(url); note("Its link is copied."); } } catch { /* thought better of it */ }
  });

  // ---- drag to look round, pinch to zoom, tap to throw the ball
  const touches = new Map();
  let moved = 0, began = 0, apart = 0;
  const spread = () => { const [a, b] = [...touches.values()]; return Math.hypot(a.x - b.x, a.y - b.y); };
  canvas.onpointerdown = (e) => {
    canvas.setPointerCapture(e.pointerId);
    touches.set(e.pointerId, { x: e.clientX, y: e.clientY });
    if (touches.size === 1) { moved = 0; began = performance.now(); } else { moved = 99; apart = spread(); }
    document.activeElement?.blur?.();
  };
  canvas.onpointermove = (e) => {
    const t = touches.get(e.pointerId);
    if (!t) return;
    const dx = e.clientX - t.x, dy = e.clientY - t.y;
    t.x = e.clientX; t.y = e.clientY;
    moved += Math.hypot(dx, dy);
    if (touches.size === 1 && moved > 8) n.orbit(-dx * 0.008, dy * 0.006);
    else if (touches.size === 2) { const now = spread(); if (now > 0 && apart > 0) n.zoom(apart / now); apart = now; }
  };
  canvas.onpointerup = (e) => {
    touches.delete(e.pointerId);
    if (moved <= 8 && performance.now() - began < 400) { const r = canvas.getBoundingClientRect(); n.throw((e.clientX - r.left) / r.width, (e.clientY - r.top) / r.height); $("note").hidden = true; }
  };
  canvas.onpointercancel = (e) => touches.delete(e.pointerId);
  canvas.addEventListener("wheel", (e) => { e.preventDefault(); n.zoom(Math.exp(e.deltaY * 0.001)); }, { passive: false });

  // ---- layout and frames
  const layout = () => {
    const r = $("panel").getBoundingClientRect(), beside = r.top < 1, s = document.documentElement.style;
    s.setProperty("--under", beside ? "0px" : `${Math.max(0, innerHeight - r.top - 18)}px`);
    s.setProperty("--beside", beside ? `${Math.max(0, innerWidth - r.left)}px` : "0px");
  };
  addEventListener("resize", layout);
  const known = unpack(location.hash.slice(1)) ?? unpack(localStorage.getItem("creature") ?? "");
  try { await hatch(known ?? fresh("puppy")); } catch { await hatch(fresh("puppy")); }
  addEventListener("hashchange", () => { const her = unpack(location.hash.slice(1)); if (her && pack(her) !== pack(me)) hatch(her).then(dressPanel); });
  $("cover").hidden = true;
  $("top").hidden = $("panel").hidden = $("mind").hidden = false;
  dressPanel();
  layout();
  let mind = "";
  frames(canvas, n, (dt) => {
    n.frame(dt);
    const m = n.mood();
    if (m !== mind) { mind = m; $("mind").textContent = MIND[m] ?? m; }
  }, () => (took ? `\ngrown in ${Math.round(took)} ms` : ""));
  n.face();
  note("Tap the floor to throw a ball.", 5000);
  window.nursery = { n, sliders, fresh, written, grown, KINDS }; // for trying things from the browser's console
}

main().catch((e) => { console.error(e); fail(`Could not start: ${e.message || e}`); });
