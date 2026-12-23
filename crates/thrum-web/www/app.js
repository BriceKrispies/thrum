import init, { Viewer } from "./pkg/thrum_web.js";
import { $, button, canvasSize, edges, fail, file, frames, gestures, get, obstacle, press, progress, swipes } from "./page.js";
import { CLOTH, HAIR, HAIR_TINT, hairs, outfit, paintsOf, partsOf, save, saved, SKIN_TINT } from "./look.js";

const canvas = $("view");

async function main() {
  const why = obstacle();
  if (why) return fail(why);

  const [list] = await Promise.all([fetch("characters/manifest.json").then((r) => r.json()), init()]);
  [canvas.width, canvas.height] = canvasSize(canvas);
  const v = await Viewer.create(canvas);

  // ---- wardrobe: what is worn, kept on this phone between visits
  const wear = saved();
  let body = null;
  const items = () => {
    if (wear.holding === "none") return [];
    if (wear.holding !== "auto") return wear.holding.split(" ");
    return (once ?? going).items;
  };
  const dress = () => v.wear([...partsOf(wear, body), ...items()]);
  // Textures are fetched the first time they are needed and only reloaded when they change.
  const painted = new Map();
  const paint = async (material, which = 0, tint = [1, 1, 1]) => {
    const m = list.materials[material], key = `${which} ${tint}`;
    if (painted.get(material) === key) return;
    painted.set(material, key);
    const [c, n, o] = await Promise.all([file(m.color[which]), file(m.normal), file(m.orm)]);
    if (painted.get(material) === key) v.set_texture(material, c, n, o, new Float32Array(tint));
  };
  const paintAll = () => Promise.all(paintsOf(wear, body.id).map((p) => paint(...p)));

  // ---- moves: some go on until the next is chosen, the others play once and hand back
  let moves = [], going = null, once = null, group = 0, slow = false, frozen = false, tab = "moves";
  const idOf = (id) => moves.find((m) => m.id === id);
  let loading = 0;
  const embody = async (id) => {
    const mine = ++loading;
    const b = list.bodies.find((x) => x.id === id) ?? list.bodies[0];
    const [rig, parts] = await Promise.all([get(b.rig), get(b.parts, progress)]);
    if (mine !== loading) return;
    const was = going?.id ?? "jog";
    body = b;
    moves = b.groups.flatMap((g) => g.items);
    going = idOf(was);
    once = null;
    await paintAll();
    v.load(rig, parts, going.id, going.speed);
    dress();
  };
  await embody(wear.body);
  const idle = () => idOf("idle");

  const setFrozen = (on) => { frozen = on; $("pause").setAttribute("aria-pressed", String(on)); };
  const act = (m) => v.act(m.id, new Float32Array(m.carry), new Float32Array(m.travel), !!m.hold);
  const light = () => { if (tab === "moves") for (const b of $("moves").children) b.classList.toggle("on", b.dataset.id === (once ?? going).id); };
  const go = (m) => {
    setFrozen(false);
    if (m.loop) {
      if (m === going && !once) return;
      // Sitting down, standing up and the like bridge the two.
      const bridge = m === going ? null : going.exit && !m.exit ? going.exit : m.enter && !going.enter ? m.enter : null;
      v.play(m.id, m.speed);
      if (bridge) act({ ...bridge, items: m.items });
      going = m;
      once = null;
    } else {
      act(m);
      once = m;
    }
    light();
    pace();
    dress();
  };
  const pace = () => { const p = +$("speed").value; $("speedOut").value = going.speed ? `${(p * going.speed).toFixed(1)} m/s` : `${p.toFixed(2)}×`; };

  // Wardrobe pages: each a label and its choices, which know whether they are on.
  const style = (key) => ["peasant", "ranger"].map((k) => ({ label: k === "peasant" ? "Peasant" : "Ranger", on: wear[key] === k, pick: () => { wear[key] = k; } }));
  const extra = (label, key) => ({ label, on: wear[key], pick: () => { wear[key] = !wear[key]; } });
  const all = (k) => () => Object.assign(wear, outfit(k), k === "peasant" ? { hood: false } : {});
  const dots = (tints, key) => Object.entries(tints).map(([label, t]) => ({ label, dot: `rgb(${t.map((x) => Math.min(255, Math.round(x * 215)))})`, on: wear[key] === label, pick: () => { wear[key] = label; } }));
  const cloth = (k, name) => Object.entries(CLOTH[k]).map(([label, dot], i) => ({ label: `${name}: ${label}`, dot, on: wear[k] === i, pick: () => { wear[k] = i; } }));
  const wardrobe = [
    ["Outfit", () => ["peasant", "ranger"].map((k) => ({ label: k === "peasant" ? "Peasant" : "Ranger", on: ["top", "arms", "legs", "feet"].every((s) => wear[s] === k), pick: all(k) }))],
    ["Colours", () => { const a = cloth("ranger", "Ranger"), b = cloth("peasant", "Peasant"); return a.flatMap((x, i) => [x, b[i]]); }],
    ["Body", () => list.bodies.map((b) => ({ label: b.label, on: wear.body === b.id, pick: () => { wear.body = b.id; } }))],
    ["Hair", () => [...hairs(body).map((h, i) => ({ label: HAIR[h], on: !wear.hood && wear.hair === i, pick: () => { wear.hair = i; wear.hood = false; } })), ...(body.id === "male" ? [extra("Beard", "beard")] : [])]],
    ["Hair colour", () => dots(HAIR_TINT, "hairTint")],
    ["Skin", () => dots(SKIN_TINT, "skin")],
    ["Top", () => style("top")], ["Sleeves", () => style("arms")], ["Legs", () => style("legs")], ["Boots", () => style("feet")],
    ["Extras", () => [extra("Hood", "hood"), extra("Shoulder pad", "shoulder"), extra("Bracers", "bracers"), extra("Belts", "belts"), extra("Knee pads", "kneepads")]],
    ["In hand", () => [["auto", "Suits the move"], ["none", "Nothing"], ["sword", "Sword"], ["sword shield", "Sword & shield"], ["shield", "Shield"], ["axe", "Axe"], ["mug", "Mug"]].map(([k, label]) => ({ label, on: wear.holding === k, pick: () => { wear.holding = k; } }))],
  ];
  const changed = async () => {
    save(wear);
    if (wear.body !== body.id) await embody(wear.body);
    else { dress(); await paintAll(); }
    if (tab === "wear") fill();
  };
  const fill = () => {
    const at = $("moves").scrollLeft;
    $("moves").replaceChildren(...(tab === "moves"
      ? body.groups[group].items.map((m) => { const b = button(m.label, () => go(m)); b.dataset.id = m.id; return b; })
      : wardrobe[group][1]().map((c) => {
          const b = button(c.label, () => { c.pick(); changed(); });
          b.classList.toggle("on", c.on);
          b.setAttribute("aria-pressed", String(c.on));
          if (c.dot) { const d = document.createElement("span"); d.className = "dot"; d.style.background = c.dot; b.prepend(d); }
          return b;
        })));
    $("moves").scrollLeft = at;
    edges($("moves"));
    light();
  };
  const open = (i) => {
    group = i;
    [...$("groups").children].forEach((b, k) => b.setAttribute("aria-selected", String(k === i)));
    $("groups").children[i].scrollIntoView({ behavior: "smooth", inline: "center", block: "nearest" });
    $("moves").scrollLeft = 0;
    fill();
  };
  const show = (which) => {
    tab = which;
    $("tabMoves").setAttribute("aria-selected", String(tab === "moves"));
    $("tabWear").setAttribute("aria-selected", String(tab === "wear"));
    const names = tab === "moves" ? body.groups.map((g) => g.label) : wardrobe.map(([n]) => n);
    $("groups").replaceChildren(...names.map((n, i) => { const b = button(n, () => open(i)); b.setAttribute("role", "tab"); return b; }));
    $("groups").scrollLeft = 0;
    open(0);
    edges($("groups"));
  };
  press($("tabMoves"), () => show("moves"));
  press($("tabWear"), () => show("wear"));
  let inside = false;
  const look = (on) => { inside = on; $("eyes").setAttribute("aria-pressed", String(on)); v.set_first_person(on); $("fp").hidden = !on; layout(); };
  const fpView = () => { const a = +$("fpView").value; v.set_arms_view(a); $("fpOut").value = a < 0.2 ? "eyes" : a > 0.8 ? "chest" : "between"; localStorage.setItem("fpView", a); };
  $("fpView").value = localStorage.getItem("fpView") ?? 1;
  $("fpView").oninput = fpView;
  fpView();
  press($("eyes"), () => look(!inside));
  swipes($("groups"));
  swipes($("moves"));
  press($("stop"), () => go(idle()));
  press($("slow"), () => { slow = !slow; $("slow").setAttribute("aria-pressed", String(slow)); });
  press($("pause"), () => setFrozen(!frozen));
  $("speed").oninput = pace;
  pace();
  for (const b of document.querySelectorAll("[data-view]")) press(b, () => { if (inside) look(false); v.view_from(+b.dataset.view); });

  // ---- camera: one finger orbits, two pinch
  gestures(canvas, (dx, dy) => v.orbit(-dx * 0.008, dy * 0.006 * (inside ? -1 : 1)), (f) => v.zoom(f));

  // ---- layout: keep the canvas clear of the controls, below or beside it
  const layout = () => {
    const r = $("panel").getBoundingClientRect();
    const beside = r.top < 1;
    const s = document.documentElement.style;
    s.setProperty("--under", beside ? "0px" : `${Math.max(0, innerHeight - r.top - 20)}px`);
    s.setProperty("--beside", beside ? `${Math.max(0, innerWidth - r.left - 20)}px` : "0px");
  };
  addEventListener("resize", () => { layout(); edges($("groups")); edges($("moves")); });

  // ---- frames
  frames(canvas, v, (dt) => {
    v.frame(frozen ? 0 : dt * +$("speed").value * (slow ? 0.25 : 1));
    if (once && !v.acting()) { once = null; light(); dress(); }
  });
  $("cover").hidden = true;
  $("panel").hidden = $("views").hidden = false;
  show("moves");
  layout();
}

main().catch((e) => { console.error(e); fail(`Could not start: ${e.message || e}`); });
