// Take the pictures for the menu: one moment in the yard, in every look, from the same spot.
//
//     node scripts/posters.mjs [https://localhost:8443/play.html]     needs scripts/web.py running, and ffmpeg
import { execFileSync, spawn } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const url = process.argv[2] ?? "https://localhost:8443/play.html";
const out = path.join(path.dirname(fileURLToPath(import.meta.url)), "../crates/thrum-web/www/posters");
const LOOKS = "plain painted storybook cartoon grim ps1 ink moebius paper glass woodcut clay tapestry voxel game_boy noir".split(" ");
const chrome = ["C:/Program Files/Google/Chrome/Application/chrome.exe", "C:/Program Files (x86)/Google/Chrome/Application/chrome.exe", "/usr/bin/google-chrome"].find(fs.existsSync);
const port = 9400 + Math.floor(Math.random() * 500);
const work = fs.mkdtempSync(path.join(os.tmpdir(), "posters-"));
const c = spawn(chrome, ["--headless=new", `--remote-debugging-port=${port}`, `--user-data-dir=${work}/profile`, "--ignore-certificate-errors", "--no-first-run", "--enable-gpu", "about:blank"], { stdio: "ignore" });
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
let page;
for (let i = 0; i < 40 && !page; i++) { await sleep(250); try { page = (await (await fetch(`http://127.0.0.1:${port}/json`)).json()).find((x) => x.type === "page"); } catch {} }
const ws = new WebSocket(page.webSocketDebuggerUrl);
await new Promise((r) => { ws.onopen = r; });
let id = 0;
const wait = new Map();
ws.onmessage = (m) => { const d = JSON.parse(m.data); wait.get(d.id)?.(d.result ?? d.error); };
const cmd = (method, params = {}) => new Promise((r) => { wait.set(++id, r); ws.send(JSON.stringify({ id, method, params })); });
const ev = async (e) => (await cmd("Runtime.evaluate", { expression: e, returnByValue: true, awaitPromise: true })).result?.value;
await cmd("Emulation.setDeviceMetricsOverride", { width: 700, height: 700, deviceScaleFactor: 2, mobile: true });
await cmd("Page.enable");
await cmd("Page.navigate", { url });
for (let i = 0; i < 160; i++) { await sleep(250); if (await ev("document.getElementById('cover')?.hidden===true")) break; }
// Stop the clock, clear the buttons away, and act out the moment by hand: the leap in the third blow.
await ev(`(()=>{ window.requestAnimationFrame=()=>0; const s=document.createElement('style'); s.textContent='body>*:not(#view){display:none!important}'; document.head.append(s); })()`);
await sleep(300);
await ev(`(()=>{ const on=(n)=>{for(let i=0;i<n;i++)yard.frame(1/60)}; yard.turn(3.25,-0.12); yard.zoom(0.7); on(30);
  yard.deed('attack'); on(4); yard.deed('attack'); on(4); yard.deed('attack'); on(${process.env.MOMENT ?? 84}); })()`);
fs.mkdirSync(out, { recursive: true });
for (const look of LOOKS) {
  // Long enough for its shaders to be ready; no time passes in the yard.
  await ev(`(async()=>{ yard.set_look('${look}'); for(let i=0;i<14;i++){ yard.frame(0); await new Promise(r=>setTimeout(r,120)); } })()`);
  const shot = await cmd("Page.captureScreenshot", { format: "jpeg", quality: 96 });
  const jpg = path.join(work, `${look}.jpg`);
  fs.writeFileSync(jpg, Buffer.from(shot.data, "base64"));
  execFileSync("ffmpeg", ["-v", "error", "-y", "-i", jpg, "-vf", "scale=1200:-1:flags=lanczos", "-quality", "74", path.join(out, `${look}.webp`)]);
}
await cmd("Browser.close");
c.kill();
console.log(`${LOOKS.length} posters, ${Math.round(fs.readdirSync(out).reduce((n, f) => n + fs.statSync(path.join(out, f)).size, 0) / 1024)} KB`);
process.exit(0);
