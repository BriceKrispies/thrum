// What the wardrobe and the yard both need: getting started on a phone, buttons that never miss a tap, and downloads.

export const $ = (id) => document.getElementById(id);

export function fail(text) {
  $("cover").hidden = false;
  $("bar").hidden = true;
  $("msg").textContent = text;
}

// Why this browser cannot show the page, if it cannot.
export function obstacle() {
  if (!window.isSecureContext) return "WebGPU needs a secure page. Open this address with https:// instead of http://.";
  if (!navigator.gpu) return "This browser has no WebGPU. Use an up-to-date Chrome on Android 12 or newer, or Safari on iOS 26 or newer.";
  return null;
}

export const progress = (f) => { $("bar").firstElementChild.style.width = `${Math.round(f * 100)}%`; };

// Act when the finger lifts off the button. Browsers drop the click of a tap that follows a drag
// too closely; keyboards and screen readers still arrive as a click with no pointer.
export function press(el, act) {
  let down = null;
  el.addEventListener("pointerdown", (e) => { down = e.pointerId; });
  el.addEventListener("pointercancel", () => { down = null; });
  el.addEventListener("pointerup", (e) => {
    const r = el.getBoundingClientRect();
    const inside = e.clientX >= r.left && e.clientX <= r.right && e.clientY >= r.top && e.clientY <= r.bottom;
    if (down === e.pointerId && inside) act();
    down = null;
  });
  el.addEventListener("click", (e) => { if (e.detail === 0) act(); });
}

export function button(label, act) {
  const b = document.createElement("button");
  b.textContent = label;
  press(b, act);
  return b;
}

// A row that swipes sideways, its edges fading where there is more to see.
export const edges = (el) => {
  el.classList.toggle("before", el.scrollLeft > 4);
  el.classList.toggle("after", el.scrollLeft + el.clientWidth < el.scrollWidth - 4);
};
export function swipes(el) {
  el.addEventListener("scroll", () => edges(el), { passive: true });
  // A mouse wheel moves it too.
  el.addEventListener("wheel", (e) => { if (!e.deltaX) { e.preventDefault(); el.scrollLeft += e.deltaY; } }, { passive: false });
}

async function download(url, onPart) {
  const res = await fetch(url);
  if (!res.ok) throw new Error(`${url}: ${res.status}`);
  const total = Number(res.headers.get("Content-Length")) || 0;
  const reader = res.body.getReader();
  const parts = [];
  let got = 0;
  for (;;) {
    const { done, value } = await reader.read();
    if (done) break;
    parts.push(value);
    got += value.length;
    if (total) onPart(Math.min(1, got / total));
  }
  const all = new Uint8Array(got);
  let at = 0;
  for (const p of parts) { all.set(p, at); at += p.length; }
  return all;
}
// The big ones are kept compressed, and unpacked here: not every host does that on the way.
export const get = (name, onPart) => fetched(`characters/${name}`, onPart);
export const fetched = async (path, onPart = () => {}) => {
  if (!/\.(bin|glb)$/.test(path)) return download(path, onPart);
  const packed = await download(`${path}.gz`, onPart);
  return new Uint8Array(await new Response(new Blob([packed]).stream().pipeThrough(new DecompressionStream("gzip"))).arrayBuffer());
};

// Small files, each fetched once.
const files = new Map();
export const file = (name) => {
  if (!name) return Promise.resolve(new Uint8Array());
  if (!files.has(name)) files.set(name, get(name));
  return files.get(name);
};

// Phones have very dense screens; past two pixels per point the extra work does not show.
export function canvasSize(canvas) {
  const dpr = Math.min(window.devicePixelRatio || 1, 2);
  return [Math.max(1, Math.round(canvas.clientWidth * dpr)), Math.max(1, Math.round(canvas.clientHeight * dpr))];
}

// Draw for as long as the page is open: `draw(seconds)` once per screen refresh.
// `onRate(fps)` hears how it is going twice a second and may answer with a note to show.
export function frames(canvas, viewer, draw, onRate = () => "") {
  let last = performance.now(), count = 0, since = last, shown = 0;
  const step = (now) => {
    const dt = Math.max(0, (now - last) / 1000);
    last = now;
    const [w, h] = canvasSize(canvas);
    if (w !== canvas.width || h !== canvas.height) { canvas.width = w; canvas.height = h; viewer.resize(w, h); }
    try { draw(dt); } catch (e) { return fail(`The page stopped: ${e}`); }
    count++;
    if (now - since > 500) {
      const fps = Math.round((count * 1000) / (now - since));
      if (shown++) $("info").textContent = `${fps} fps${onRate(fps)}`;
      count = 0; since = now;
    }
    requestAnimationFrame(step);
  };
  requestAnimationFrame(step);
}

// Drags and pinches on the canvas.
// A touch that neither moves nor stays is a tap, told where it was (0 to 1 across and down).
export function gestures(canvas, onDrag, onPinch, onTap = null) {
  const touches = new Map();
  const spread = () => { const [a, b] = [...touches.values()]; return Math.hypot(a.x - b.x, a.y - b.y); };
  let apart = 0, moved = 0, began = 0;
  canvas.onpointerdown = (e) => {
    canvas.setPointerCapture(e.pointerId);
    touches.set(e.pointerId, { x: e.clientX, y: e.clientY });
    if (touches.size === 1) { moved = 0; began = performance.now(); } else moved = 99;
    if (touches.size === 2) apart = spread();
  };
  canvas.onpointermove = (e) => {
    const t = touches.get(e.pointerId);
    if (!t) return;
    const dx = e.clientX - t.x, dy = e.clientY - t.y;
    t.x = e.clientX; t.y = e.clientY;
    moved += Math.hypot(dx, dy);
    if (touches.size === 1 && (!onTap || moved > 8)) onDrag(dx, dy);
    else if (touches.size === 2) { const now = spread(); if (now > 0 && apart > 0) onPinch(apart / now); apart = now; }
  };
  canvas.onpointercancel = (e) => touches.delete(e.pointerId);
  canvas.onpointerup = (e) => {
    if (!touches.delete(e.pointerId) || !onTap || moved > 8 || performance.now() - began > 400) return;
    const r = canvas.getBoundingClientRect();
    onTap((e.clientX - r.left) / r.width, (e.clientY - r.top) / r.height);
  };
  canvas.addEventListener("wheel", (e) => { e.preventDefault(); onPinch(Math.exp(e.deltaY * 0.001)); }, { passive: false });
}
