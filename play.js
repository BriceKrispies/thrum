// A yard to walk about in, with people who have things to do. This page owns the thumbstick, the
// buttons and who plays whom; what happens is up to the scene (crates/thrum-stage).
import init, { Show } from "./pkg/thrum_web.js";
import { $, button, canvasSize, edges, fail, file, frames, gestures, get, obstacle, press, progress, swipes } from "./page.js";
import { paintsOf, partsOf } from "./look.js";
import { addOwn, CAST, character } from "./cast.js";
import { LOOKS } from "./looks.js";
import * as pet from "./pet.js";

const NAMES = { you: "You", mara: "Mara", bram: "Bram" };
const ROLES = { player: "You steer", worker: "Works", guard: "Keeps watch", companion: "Follows you" };
const canvas = $("view");

async function main() {
  const why = obstacle();
  if (why) return fail(why);
  const [list, own, scene, things] = await Promise.all([
    fetch("characters/manifest.json").then((r) => r.json()), fetch("characters/own/list.json").then((r) => (r.ok ? r.json() : [])), fetch("scenes/yard.json").then((r) => r.text()), get("things.bin"), init()]);
  addOwn(own);
  [canvas.width, canvas.height] = canvasSize(canvas);
  const show = await Show.create(canvas, scene, things);

  // ---- keeping up: a phone that cannot draws a little less finely, if that turns out to help
  let detail = 1, slow = 0, before = 0, settled = false;
  const fresh = () => { detail = 1; slow = 0; settled = false; show.set_detail(1); };
  const keepUp = (fps) => {
    if (document.hidden || settled) return detail < 1 ? `\n${Math.round(detail * 100)}% detail` : "";
    if (before && ++slow === 3) {
      // A step down has had time to show: keep it only if it was worth it.
      if (fps < before * 1.08) { detail = Math.min(1, detail / 0.8); show.set_detail(detail); settled = true; }
      before = 0; slow = 0;
    } else if (!before) {
      slow = fps < 50 ? slow + 1 : 0;
      if (slow === 4) { if (detail > 0.52) { before = fps; detail *= 0.8; show.set_detail(detail); } else settled = true; slow = 0; }
    }
    return detail < 1 ? `\n${Math.round(detail * 100)}% detail` : "";
  };

  // ---- characters, each brought in the first time somebody is to look like it
  const once = new Map();
  const first = (key, make) => { if (!once.has(key)) once.set(key, make()); return once.get(key); };
  const texture = (material, which = 0, tint = [1, 1, 1], as = `${material} ${which} ${tint}`) => first(as, async () => {
    const m = typeof material === "string" ? list.materials[material] : material;
    const [c, n, o] = await Promise.all([file(m.color[which]), file(m.normal), file(m.orm)]);
    show.set_texture(as, c, n, o, new Float32Array(tint));
    return as;
  });
  let brought = 0;
  const body = (id) => first(`body ${id}`, async () => {
    const b = list.bodies.find((x) => x.id === id);
    const [rig, parts] = await Promise.all([get(b.rig), get(b.parts, (f) => progress((brought + f) / 2))]);
    show.add_body(id, rig, parts);
    brought++;
    return b;
  });
  const bring = (id) => first(`character ${id}`, async () => {
    const o = CAST[id].own;
    if (o) {
      const b = list.bodies.find((x) => x.id === o.body);
      const [rig, parts] = await Promise.all([get(b.rig), get(o.parts)]);
      show.add_body(id, rig, parts);
      const paint = Object.fromEntries(await Promise.all(Object.entries(o.materials).map(async ([m, files]) => [m, await texture(files, 0, [1, 1, 1], m)])));
      return show.add_character(id, character(id, b.groups.flatMap((g) => g.items), id, o.wear, paint));
    }
    const wear = CAST[id].wear();
    const b = await body(wear.body);
    const parts = partsOf(wear, b);
    const paint = Object.fromEntries(await Promise.all(paintsOf(wear, b.id).map(async ([m, which, tint]) => [m, await texture(m, which, tint)])));
    show.add_character(id, character(id, b.groups.flatMap((g) => g.items), b.id, parts, paint));
  });
  const playing = {};
  const cast = async (actor, id) => { playing[actor] = id; await bring(id); if (playing[actor] !== id) return; show.set_character(actor, id); fresh(); };
  // The things about the yard are painted under their materials' own names.
  await Promise.all([...["props", "metal", "furniture", "cloth"].map((t) => texture(`trim_${t}`, 0, [1, 1, 1], `trim_${t}`)), cast("you", "yours"), cast("mara", "farmer"), cast("bram", "smith")]);

  // ---- the animal that comes along: the one made last on its own page, or any as the artist made it
  const animals = await pet.animals();
  const mine = pet.kept(animals);
  const PET_ROLES = { heel: "Follows you", stay: "Stays there", own: "Does as it likes" };
  // `yes` for one's own, `no`, or the name of another.
  let petIs = localStorage.getItem("pet") ?? "yes", petDoes = "heel", petAsked = 0;
  const bringPet = async (which) => {
    petIs = which;
    localStorage.setItem("pet", which);
    const turn = ++petAsked;
    if (which === "no") return show.send_pet_away();
    const me = which === "yes" ? mine ?? pet.fresh(animals, "Husky") : pet.fresh(animals, pet.known(animals, which) ? which : "Husky");
    const a = pet.known(animals, me.id), glb = await pet.model(a);
    if (turn !== petAsked) return;
    show.bring_pet(glb, JSON.stringify(a), pet.shape(me), pet.coat(animals, me), pet.nature(me));
    show.tell_pet(petDoes);
    fresh();
  };
  // The yard is no worse a place without it.
  await bringPet(petIs).catch((e) => console.error(e));

  // ---- who is who
  const actors = Object.keys(NAMES);
  const roles = () => { const r = show.roles(), o = {}; for (let i = 0; i < r.length; i += 2) o[r[i]] = r[i + 1]; return o; };
  let who = "mara";
  const row = (id, choices) => {
    const el = $(id), at = el.scrollLeft;
    el.replaceChildren(...choices.map(([label, on, act]) => { const b = button(label, act); b.classList.toggle("on", on); b.setAttribute("aria-pressed", String(on)); return b; }));
    el.scrollLeft = at;
    edges(el);
  };
  const people = () => {
    const r = roles();
    row("who", actors.map((a) => [NAMES[a], a === who, () => { who = a; people(); }]));
    // One's own come first.
    const rank = ([id, c]) => (id === "yours" ? 0 : c.own ? 1 : 2);
    row("looks", Object.entries(CAST).sort((a, b) => rank(a) - rank(b)).map(([id, c]) => [c.label, playing[who] === id, () => { cast(who, id).catch((e) => fail(`Could not change: ${e.message || e}`)); people(); }]));
    row("pets", [[mine ? "The one you made" : "Husky", "yes"], ["None", "no"], ...animals.filter((a) => mine || a.id !== "Husky").map((a) => [a.label, a.id])].map(([label, id]) => [label, petIs === id, () => { bringPet(id).catch((e) => fail(`Could not bring it: ${e.message || e}`)); people(); }]));
    row("petRoles", petIs === "no" ? [] : Object.entries(PET_ROLES).map(([k, label]) => [label, petDoes === k, () => { petDoes = k; show.tell_pet(k); people(); }]));
    // Someone has to be steered: hand the reins over by taking up another.
    row("roles", Object.entries(ROLES).filter(([k]) => r[who] !== "player" || k === "player").map(([k, label]) => [label, r[who] === k, () => { show.set_role(who, k); people(); }]));
  };
  const sheet = (on) => { $("sheet").hidden = !on; $("play").hidden = on; if (on) people(); else release(); };
  press($("people"), () => sheet($("sheet").hidden));
  press($("done"), () => sheet(false));
  for (const id of ["who", "looks", "roles", "pets", "petRoles"]) swipes($(id));

  // ---- the thumbstick, and keys for a computer
  const pad = $("stick"), knob = $("knob");
  const keys = new Set();
  let thumb = null, push = [0, 0];
  const steer = () => {
    const k = (a, b) => (keys.has(a) || keys.has(b) ? 1 : 0);
    const x = push[0] + k("KeyD", "ArrowRight") - k("KeyA", "ArrowLeft"), y = push[1] + k("KeyW", "ArrowUp") - k("KeyS", "ArrowDown");
    const size = keys.has("ShiftLeft") ? 0.25 : 1;
    show.stick(thumb === null ? x * size : x, thumb === null ? y * size : y);
  };
  const lean = (e) => {
    const r = pad.getBoundingClientRect(), reach = r.width / 2 - 22;
    let x = (e.clientX - r.left - r.width / 2) / reach, y = (r.top + r.height / 2 - e.clientY) / reach;
    const far = Math.max(1, Math.hypot(x, y));
    x /= far; y /= far;
    knob.style.transform = `translate(${x * reach}px, ${-y * reach}px)`;
    // The first part of the way is for walking slowly, the last for running.
    const d = Math.hypot(x, y), hard = d < 0.1 ? 0 : d < 0.55 ? 0.26 * (d / 0.55) : d < 0.75 ? 0.26 + 0.74 * ((d - 0.55) / 0.2) : 1;
    push = d ? [(x / d) * hard, (y / d) * hard] : [0, 0];
    steer();
  };
  const release = () => { thumb = null; push = [0, 0]; knob.style.transform = ""; steer(); };
  pad.onpointerdown = (e) => { thumb = e.pointerId; pad.setPointerCapture(e.pointerId); lean(e); };
  pad.onpointermove = (e) => { if (e.pointerId === thumb) lean(e); };
  pad.onpointerup = pad.onpointercancel = (e) => { if (e.pointerId === thumb) release(); };
  // These act as the finger lands, as in any game.
  const now = (id, act) => { $(id).addEventListener("pointerdown", (e) => { e.preventDefault(); act(); }); $(id).addEventListener("click", (e) => { if (e.detail === 0) act(); }); };
  now("jump", () => show.jump());
  now("roll", () => show.deed("roll"));
  now("attack", () => show.deed("attack"));
  now("use", () => show.use_spot());
  const taps = { Space: () => show.jump(), KeyF: () => show.deed("attack"), KeyC: () => show.deed("roll"), KeyE: () => show.use_spot() };
  addEventListener("keydown", (e) => { if (e.target.tagName === "BUTTON" && e.code === "Space") return; if (!e.repeat) taps[e.code]?.(); keys.add(e.code); steer(); });
  addEventListener("keyup", (e) => { keys.delete(e.code); steer(); });
  addEventListener("blur", () => { keys.clear(); release(); });

  // ---- the look of it all
  let look = Math.max(0, LOOKS.findIndex(([id]) => id === localStorage.getItem("look")));
  let soon = 0;
  const flip = (by) => {
    look = (look + by + LOOKS.length) % LOOKS.length;
    show.set_look(LOOKS[look][0]);
    fresh();
    $("look").textContent = LOOKS[look][1];
    localStorage.setItem("look", LOOKS[look][0]);
    // Have the ones on either side ready, for the next flip not to stutter.
    clearTimeout(soon);
    soon = setTimeout(() => { for (const by of [1, LOOKS.length - 1]) show.prepare_look(LOOKS[(look + by) % LOOKS.length][0]); fresh(); }, 900);
    [...$("allLooks").children].forEach((b, i) => { b.classList.toggle("on", i === look); b.setAttribute("aria-pressed", String(i === look)); });
  };
  // The name opens them all.
  const list_ = (on) => { $("allLooks").hidden = !on; $("look").setAttribute("aria-expanded", String(on)); };
  $("allLooks").append(...LOOKS.map(([, label], i) => button(label, () => { flip(i - look); list_(false); })));
  press($("look"), () => list_($("allLooks").hidden));
  canvas.addEventListener("pointerdown", () => list_(false));
  flip(0);
  press($("prevLook"), () => flip(-1));
  press($("nextLook"), () => flip(1));

  let inside = false;
  press($("eyes"), () => { inside = !inside; $("eyes").setAttribute("aria-pressed", String(inside)); show.set_first_person(inside); });
  gestures(canvas, (dx, dy) => show.turn(-dx * 0.007, dy * 0.005), (f) => show.zoom(f));

  // ---- frames
  const tags = actors.map((a) => { const t = document.createElement("div"); t.className = "name"; t.textContent = NAMES[a]; t.hidden = true; $("names").append(t); return t; });
  let hand = "";
  frames(canvas, show, (dt) => {
    show.frame(dt);
    const at = show.labels();
    tags.forEach((t, i) => {
      const [x, y, on] = at.subarray(i * 3, i * 3 + 3);
      t.hidden = !on;
      if (on) t.style.transform = `translate(${x * canvas.clientWidth}px, ${y * canvas.clientHeight}px) translate(-50%, -100%)`;
    });
    const h = show.at_hand();
    if (h !== hand) { hand = h; $("use").hidden = !h; $("use").textContent = h; }
  }, keepUp);
  window.yard = show; // for trying things from the browser's console
  $("cover").hidden = true;
  $("top").hidden = $("play").hidden = $("looks-bar").hidden = false;
}

main().catch((e) => { console.error(e); fail(`Could not start: ${e.message || e}`); });
