// Visual regression of the console: every screen in light and dark at desktop and phone
// width, and the loading, empty and error states of every data screen at desktop width,
// compared pixel by pixel with the baselines in e2e/visual/<platform>/.
//
// The API is answered from e2e/visual/fixtures.json and the clock is frozen at the moment the
// fixtures were recorded, so a screen renders the same way on every run; only the console's
// own assets come from the running conduit. Rendering differs a little between machines and
// browser builds, so baselines are kept per platform (CONSOLE_VISUAL_PLATFORM, default
// "local"); scripts/console-visual.sh runs this in a pinned container for the shared ones.
//
//   node e2e/visual.mjs record  BASE           record fixtures from a running demo (as root)
//   node e2e/visual.mjs compare BASE OUTDIR    compare; differences and diffs go to OUTDIR
//   node e2e/visual.mjs update  BASE OUTDIR    write the current rendering as the baselines
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import pixelmatch from "pixelmatch";
import { PNG } from "pngjs";
import { launch } from "./browser.mjs";

const [mode, base, out = "e2e/shots/visual"] = process.argv.slice(2);
if (!["record", "compare", "update"].includes(mode) || !base) {
  console.error("usage: node e2e/visual.mjs record|compare|update BASE [OUTDIR]");
  process.exit(2);
}
const here = path.dirname(new URL(import.meta.url).pathname);
const fixturesFile = path.join(here, "visual", "fixtures.json");
const platform = process.env.CONSOLE_VISUAL_PLATFORM ?? "local";
const baselineDir = path.join(here, "visual", platform);

const screens = {
  "sign-in": "/console/",
  overview: "/console/",
  sites: "/console/sites",
  upstreams: "/console/upstreams",
  certificates: "/console/certificates",
  security: "/console/security",
  cache: "/console/cache",
  configuration: "/console/configuration",
  editor: "/console/configuration/edit",
  form: "/console/configuration/form?section=site&id=app",
  audit: "/console/audit",
  access: "/console/access",
  account: "/console/account",
};


/** A fixture's key: path and query without parameters derived from the clock. */
function keyOf(u) {
  const q = new URLSearchParams(u.search);
  q.delete("since");
  const rest = q.toString();
  return u.pathname + (rest ? `?${rest}` : "");
}

// ---------------------------------------------------------------------------------------
// Recording

async function record() {
  const ctx = await browser.createBrowserContext();
  const page = await ctx.newPage();
  await page.setViewport({ width: 1440, height: 900 });
  const responses = {};
  let anonymous = null;
  page.on("response", async (r) => {
    const u = new URL(r.url());
    if (r.request().method() !== "GET" || !u.pathname.startsWith("/api/v1/") || r.status() !== 200) return;
    try {
      const body = await r.text();
      if (u.pathname === "/api/v1/auth/session" && !JSON.parse(body).authenticated) anonymous = body;
      else responses[keyOf(u)] = body;
    } catch {
      /* a response without a body (redirect, aborted) */
    }
  });
  await page.goto(base + "/console/", { waitUntil: "networkidle0" });
  await page.type("#si-user", process.env.CONSOLE_USER ?? "root");
  await page.type("#si-pass", process.env.CONSOLE_PASS ?? "admin password 1");
  await Promise.all([page.waitForSelector(".shell"), page.click("button[type=submit]")]);
  const recordedAt = Date.now();
  for (const [name, p] of Object.entries(screens)) {
    if (name === "sign-in") continue;
    await page.goto(base + p, { waitUntil: "networkidle0" });
    await new Promise((r) => setTimeout(r, 500));
  }
  if (!anonymous) throw new Error("no signed-out session answer was seen");
  // Paths and names of the machine the demo ran on are replaced, so fixtures read the same
  // everywhere and say nothing about where they were made.
  const config = JSON.parse(responses["/api/v1/config"]);
  const status = JSON.parse(responses["/api/v1/status"]);
  const dir = path.dirname(config.file.path);
  // The CLI records the operating-system account as the actor.
  const account = os.userInfo().username;
  const clean = (s) =>
    s
      .split(dir)
      .join("/srv/conduit")
      .replace(new RegExp(`"(cli:)?${account.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}"`, "g"), '"$1operator"')
      .split(`"hostname":"${status.hostname}"`)
      .join('"hostname":"edge-01"')
      .replace(/"user_agent":"[^"]*"/g, '"user_agent":"Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36"');
  const fixtures = { recordedAt, anonymous: clean(anonymous), responses: Object.fromEntries(Object.entries(responses).map(([k, v]) => [k, clean(v)])) };
  fs.mkdirSync(path.dirname(fixturesFile), { recursive: true });
  fs.writeFileSync(fixturesFile, JSON.stringify(fixtures, null, 1) + "\n");
  console.log(`recorded ${Object.keys(responses).length} answers into ${fixturesFile}`);
  await ctx.close();
}

// ---------------------------------------------------------------------------------------
// Playback and comparison

/** The same answer with nothing in it: what a fresh instance (or an empty filter) shows. */
function emptied(key, text) {
  const body = JSON.parse(text);
  if (key === "/api/v1/status") {
    return { ...body, host_names: 0, sites: [], upstreams: [], certificates: [], acme: null, crowdsec: null, cache: { ...body.cache, objects: 0, bytes: 0, evicted: 0 } };
  }
  if (key === "/api/v1/metrics/summary") return { ...body, covered_seconds: 0, points: [], current: null, blocked: [] };
  if (key === "/api/v1/users") return { ...body, users: body.users.filter((u) => u.username === "root").map((u) => ({ ...u, sessions: 1 })) };
  if (key === "/api/v1/auth/sessions") return { ...body, sessions: body.sessions.filter((s) => s.current) };
  if (key === "/api/v1/config" || key.startsWith("/api/v1/config/") || key.startsWith("/api/v1/revisions/")) return body;
  const out = { ...body };
  for (const [k, v] of Object.entries(out)) if (Array.isArray(v)) out[k] = [];
  return out;
}

function cases() {
  const list = [];
  for (const theme of ["light", "dark"]) {
    for (const width of [1440, 375]) {
      for (const screen of Object.keys(screens)) list.push({ screen, theme, width, state: "full" });
    }
  }
  for (const state of ["loading", "empty", "error"]) {
    for (const screen of Object.keys(screens)) {
      if (screen !== "sign-in") list.push({ screen, theme: "light", width: 1440, state });
    }
  }
  return list;
}

const nameOf = (c) => `${c.screen}-${c.state}-${c.theme}-${c.width}.png`;

async function shoot(fixtures, c) {
  const ctx = await browser.createBrowserContext();
  const page = await ctx.newPage();
  const problems = [];
  page.on("pageerror", (e) => problems.push(String(e)));
  await page.setViewport({ width: c.width, height: c.width < 600 ? 812 : 900 });
  await page.emulateMediaFeatures([
    { name: "prefers-color-scheme", value: c.theme },
    { name: "prefers-reduced-motion", value: "reduce" },
  ]);
  await page.evaluateOnNewDocument((now) => {
    const Real = Date;
    class Frozen extends Real {
      constructor(...a) {
        super(...(a.length ? a : [now]));
      }
      static now() {
        return now;
      }
    }
    globalThis.Date = Frozen;
  }, fixtures.recordedAt);
  await page.setRequestInterception(true);
  const held = [];
  page.on("request", (req) => {
    const u = new URL(req.url());
    if (!u.pathname.startsWith("/api/v1/")) return void req.continue();
    const key = keyOf(u);
    const json = (status, body) => req.respond({ status, contentType: "application/json", body: typeof body === "string" ? body : JSON.stringify(body) });
    if (key === "/api/v1/auth/session") return void json(200, c.screen === "sign-in" ? fixtures.anonymous : fixtures.responses[key]);
    if (req.method() !== "GET") return void json(405, { error: { code: "read_only", message: "visual tests change nothing" } });
    if (c.state === "loading") return void held.push(req);
    if (c.state === "error") return void json(503, { error: { code: "unavailable", message: "the management database is unavailable: database is locked" } });
    const text = fixtures.responses[key];
    if (text === undefined) {
      problems.push(`no fixture for ${key}`);
      return void json(404, { error: { code: "not_found", message: "no fixture" } });
    }
    json(200, c.state === "empty" ? emptied(key, text) : text);
  });
  await page.goto(base + screens[c.screen], { waitUntil: c.state === "loading" ? "domcontentloaded" : "networkidle0" });
  await page.waitForSelector(c.screen === "sign-in" ? "#si-user" : "main h1", { timeout: 10000 });
  await page.evaluate(() => document.fonts.ready);
  await new Promise((r) => setTimeout(r, 350));
  const shot = await page.screenshot({ fullPage: true });
  for (const r of held) r.abort().catch(() => {});
  await ctx.close();
  return { shot: Buffer.from(shot), problems };
}

function compare(actual, expected) {
  const a = PNG.sync.read(actual);
  const e = PNG.sync.read(expected);
  if (a.width !== e.width || a.height !== e.height) return { size: `${e.width}×${e.height} → ${a.width}×${a.height}` };
  const diff = new PNG({ width: a.width, height: a.height });
  const pixels = pixelmatch(a.data, e.data, diff.data, a.width, a.height, { threshold: 0.1 });
  return { pixels, ratio: pixels / (a.width * a.height), diff: PNG.sync.write(diff) };
}

async function run(update) {
  if (!fs.existsSync(fixturesFile)) throw new Error(`no fixtures: run "node e2e/visual.mjs record ${base}" first`);
  const fixtures = JSON.parse(fs.readFileSync(fixturesFile, "utf8"));
  fs.mkdirSync(out, { recursive: true });
  fs.mkdirSync(baselineDir, { recursive: true });
  let ok = true;
  const seen = new Set();
  for (const c of cases()) {
    const name = nameOf(c);
    seen.add(name);
    const { shot, problems } = await shoot(fixtures, c);
    const file = path.join(baselineDir, name);
    if (problems.length) {
      ok = false;
      console.log(`!! ${name}: ${problems.join("; ")}`);
    }
    if (update) {
      fs.writeFileSync(file, shot);
      continue;
    }
    if (!fs.existsSync(file)) {
      ok = false;
      fs.writeFileSync(path.join(out, name), shot);
      console.log(`!! ${name}: no baseline (run update)`);
      continue;
    }
    const r = compare(shot, fs.readFileSync(file));
    // Allow a few anti-aliasing pixels; anything visible to a person is far more.
    if (r.size || r.ratio > 0.0002) {
      ok = false;
      fs.writeFileSync(path.join(out, name), shot);
      if (r.diff) fs.writeFileSync(path.join(out, name.replace(/\.png$/, ".diff.png")), r.diff);
      console.log(`!! ${name}: ${r.size ?? `${r.pixels} pixels differ`}`);
    } else {
      console.log(`ok ${name}`);
    }
  }
  if (update) {
    for (const f of fs.readdirSync(baselineDir)) if (f.endsWith(".png") && !seen.has(f)) fs.rmSync(path.join(baselineDir, f));
    console.log(`wrote ${seen.size} baselines into ${baselineDir}`);
  }
  return ok;
}

// ---------------------------------------------------------------------------------------

const browser = await launch();
try {
  if (mode === "record") await record();
  else process.exitCode = (await run(mode === "update")) ? 0 : 1;
} finally {
  await browser.close();
}
