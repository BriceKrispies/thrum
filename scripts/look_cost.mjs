// How long a frame of the yard takes in each look, with nothing holding the frame rate back:
//
//     node scripts/look_cost.mjs [https://localhost:8443/play.html] [width height]
//
// A desktop GPU is far faster than a phone's, so compare the looks with each other, not with 16 ms;
// the large default size makes the cost per pixel stand out, as it does on a phone.
import { spawn } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

const [url = "https://localhost:8443/play.html", w = "1100", h = "2300"] = process.argv.slice(2);
const chrome = ["C:/Program Files/Google/Chrome/Application/chrome.exe", "C:/Program Files (x86)/Google/Chrome/Application/chrome.exe", "/usr/bin/google-chrome"].find(fs.existsSync);
const port = 9400 + Math.floor(Math.random() * 500);
const profile = fs.mkdtempSync(path.join(os.tmpdir(), "look-cost-"));
const c = spawn(chrome, ["--headless=new", `--remote-debugging-port=${port}`, `--user-data-dir=${profile}`, "--ignore-certificate-errors", "--no-first-run", "--enable-gpu",
  "--disable-frame-rate-limit", "--disable-gpu-vsync", "about:blank"], { stdio: "ignore" });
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
await cmd("Emulation.setDeviceMetricsOverride", { width: +w, height: +h, deviceScaleFactor: 2, mobile: true });
// Hold on to the device, to be able to wait for its work.
await cmd("Page.enable");
await cmd("Page.addScriptToEvaluateOnNewDocument", { source: "const r=GPUAdapter.prototype.requestDevice;GPUAdapter.prototype.requestDevice=async function(...a){return window.gpuDevice=await r.apply(this,a)}" });
await cmd("Page.navigate", { url });
for (let i = 0; i < 160; i++) { await sleep(250); if (await ev("document.getElementById('cover')?.hidden===true")) break; }
await sleep(1000);
await ev("window.requestAnimationFrame=()=>0"); // from here on frames are drawn by hand
await sleep(300);
for (const look of (process.env.LOOKS ?? "plain painted storybook cartoon grim ps1").split(" ")) {
  const ms = await ev(`(async()=>{ try{yard.set_look('${look}')}catch{return null}
    const run=async n=>{const t=performance.now();for(let i=0;i<n;i++){yard.frame(0.034);await gpuDevice.queue.onSubmittedWorkDone();}return (performance.now()-t)/n};
    await run(20); const all=[]; for(let i=0;i<5;i++)all.push(await run(20)); return all.sort((a,b)=>a-b)[2]; })()`);
  console.log(look.padEnd(10), ms == null ? "not there" : `${ms.toFixed(2)} ms`);
}
await cmd("Browser.close");
c.kill();
process.exit(0);
