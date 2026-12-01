// Standalone regression: builds must exist first (console build + cargo build --features
// console). Uses an isolated /tmp configuration and ephemeral local ports, never production.
// CHROME_PATH=/usr/bin/chromium-browser node console/e2e/upstreams.mjs [OUTDIR]
import { launch } from "./browser.mjs";
import assert from "node:assert/strict";
import fs from "node:fs";
import http from "node:http";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import { spawn, spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");
const binary = process.env.CONDUIT_BIN ?? path.join(root, "target/debug/conduit");
const out = process.argv[2] ?? fs.mkdtempSync(path.join(os.tmpdir(), "conduit-upstream-e2e-"));
fs.mkdirSync(out, { recursive: true });
const file = path.join(out, "conduit.yaml");
const listen = (server) => new Promise((resolve) => server.listen(0, "127.0.0.1", () => resolve(server.address().port)));
const freePort = async () => { const s = net.createServer(); const p = await listen(s); await new Promise((r) => s.close(r)); return p; };
const backend = http.createServer((req, res) => { res.end("backend-ok"); });
const backendPort = await listen(backend);
const proxyPort = await freePort();
const adminPort = await freePort();
const base = `http://127.0.0.1:${adminPort}`;
const url = `http://127.0.0.1:${backendPort}`;
fs.writeFileSync(file, `# upstream regression fixture
server:
  threads: 1
  shutdown_grace: 1s
  pid_file: ${out}/conduit.pid
  upgrade_sock: ${out}/upgrade.sock
listen:
  http: ["127.0.0.1:${proxyPort}"]
admin:
  listen: "127.0.0.1:${adminPort}"
  management: { database: ${out}/management.db, console: true }
upstreams:
  api.v1: { backends: [${url}] }
sites:
  - id: inline.test
    hosts: [inline.test]
    upstream:
      backends: [${url}]
      health_check: { type: tcp, interval: 30s } # preserve this
      passive: { failures: 4, eject: 17s }
    plugins:
      - headers: { response: { set: { X-Keep: unchanged } } }
  - id: url.test
    hosts: [url.test]
    upstream: ${url}
  - id: rules.test
    hosts: [rules.test]
    upstream: api.v1
    plugins:
      - headers: { response: { set: { X-Rule: unchanged } } }
      - rules:
          - match: { path: { prefix: /api } }
            action:
              proxy:
                upstream: { backends: [${url}], retries: 1 }
  - id: disposable.test
    hosts: [disposable.test]
    upstream: ${url}
`);
let child, browser;
const log = fs.openSync(path.join(out, "conduit.log"), "w");
const results = [];
try {
  const added = spawnSync(binary, ["manage", "-c", file, "user", "add", "root", "--role", "admin", "--password-stdin"], { input: "admin password 1\n", encoding: "utf8" });
  assert.equal(added.status, 0, added.stderr);
  child = spawn(binary, ["run", "-c", file], { stdio: ["ignore", log, log] });
  for (let i = 0; ; i++) {
    if (child.exitCode !== null) throw new Error(fs.readFileSync(path.join(out, "conduit.log"), "utf8"));
    try { if ((await fetch(base + "/api/v1/auth/session")).ok) break; } catch {}
    if (i > 100) throw new Error("admin listener did not start");
    await new Promise((r) => setTimeout(r, 100));
  }
  browser = await launch();
  const page = await browser.newPage();
  await page.setViewport({ width: 1440, height: 1000 });
  const errors = [];
  page.on("pageerror", (e) => errors.push(String(e)));
  await page.goto(base + "/console/", { waitUntil: "networkidle0" });
  await page.type("#si-user", "root");
  await page.type("#si-pass", "admin password 1");
  await page.click("button[type=submit]");
  await page.waitForSelector(".shell");
  const click = async (text) => page.waitForFunction((t) => {
    const b = [...document.querySelectorAll("button")].find((b) => b.textContent.trim().startsWith(t) && !b.disabled);
    if (!b) return false;
    b.click(); return true;
  }, { timeout: 10000 }, text);
  const wait = async (text) => {
    try {
      await page.waitForFunction((t) => document.body.textContent.includes(t), { timeout: 15000 }, text);
    } catch (e) {
      // Leave the screen and what it said for whoever reads the failure.
      await page.screenshot({ path: path.join(out, "failure.png"), fullPage: true });
      const said = await page.evaluate(() => [...document.querySelectorAll(".notice, .err")].map((n) => n.textContent.trim()).join(" | "));
      throw new Error(`"${text}" never appeared at ${page.url()}: ${said || "no notice"} (${e.message})`);
    }
  };
  const fill = async (selector, value) => page.$eval(selector, (el, v) => { el.value = v; el.dispatchEvent(new Event("input", { bubbles: true })); el.dispatchEvent(new Event("change", { bubbles: true })); }, value);
  const form = async (id, section = "upstream") => {
    await page.goto(base + `/console/configuration/form?section=${section}&id=${encodeURIComponent(id)}`, { waitUntil: "networkidle0" });
    await page.waitForSelector(section === "site" ? "#f-hosts" : "#f-backends");
  };
  const noRemove = async () => assert.equal(await page.evaluate(() => [...document.querySelectorAll("button")].some((b) => b.textContent.trim() === "Remove")), false);
  const apply = async () => {
    await click("Review changes"); await wait("Apply as revision"); await click("Apply as revision");
    await page.waitForFunction(() => !location.pathname.endsWith("/form"));
  };
  const api = (method, endpoint, body) => page.evaluate(async (m, ep, b) => {
    const session = await (await fetch("/api/v1/auth/session")).json();
    const r = await fetch(ep, { method: m, headers: { "Content-Type": "application/json", "X-CSRF-Token": session.csrf_token, "Idempotency-Key": crypto.randomUUID() }, body: b === undefined ? undefined : JSON.stringify(b) });
    const value = await r.json();
    if (!r.ok) throw new Error(JSON.stringify(value));
    return value;
  }, method, endpoint, body);
  const changeElsewhere = async (ops) => {
    const cfg = await api("GET", "/api/v1/config");
    const p = await api("POST", "/api/v1/config/patch", { base_revision: cfg.revision, ops });
    await api("POST", "/api/v1/config/apply", { base_revision: p.base_revision, document: p.document });
  };

  // Use the same Edit link as the user's broken flow.
  // The pool's row opens its sheet; Edit is in the sheet's footer.
  await page.goto(base + "/console/upstreams", { waitUntil: "networkidle0" });
  const row = 'button.rowbtn[data-name="site:inline.test"]';
  await page.waitForSelector(row); await page.click(row);
  const edit = 'dialog.sheet[open] a.btn[href*="section=upstream"]';
  await page.waitForSelector(edit); await page.click(edit); await page.waitForSelector("#f-backends");
  assert.equal(await page.$eval("#f-backends", (e) => e.value), url);
  await noRemove(); await fill("#f-retries", "2");
  await click("Review changes"); await wait("Apply as revision");
  await page.screenshot({ path: path.join(out, "inline-review.png"), fullPage: true });
  await click("Apply as revision"); await page.waitForFunction(() => location.pathname.endsWith("/upstreams"));
  let doc = fs.readFileSync(file, "utf8");
  assert.match(doc, /health_check: \{ type: tcp, interval: 30s \} # preserve this/);
  assert.match(doc, /passive: \{ failures: 4, eject: 17s \}/);
  assert.match(doc, /X-Keep: unchanged/);
  assert.equal((await api("GET", "/api/v1/config/upstream?name=site%3Ainline.test")).target.value.retries, 2);
  results.push("inline Edit link -> Review -> Apply preserves unrelated configuration");

  await form("site:url.test"); await noRemove();
  assert.equal(await page.$eval("#f-backends", (e) => e.value), url);
  await click("Review changes"); await wait("Nothing changed");
  assert.match(fs.readFileSync(file, "utf8"), new RegExp(`upstream: ${url}`));
  await fill("#f-retries", "3"); await apply();
  assert.equal((await api("GET", "/api/v1/config/upstream?name=site%3Aurl.test")).target.value.retries, 3);
  results.push("URL shorthand stays unchanged until edited, then becomes a complete pool");

  await form("site:rules.test:rule2.1"); await noRemove(); await fill("#f-retries", "4"); await apply();
  assert.equal((await api("GET", "/api/v1/config/upstream?name=site%3Arules.test%3Arule2.1")).target.value.retries, 4);
  results.push("proxy rule edits the correct nested upstream");

  await form("api.v1"); await fill("#f-retries", "5"); await apply();
  assert.equal((await api("GET", "/api/v1/config/upstream?name=api.v1")).target.value.retries, 5);
  results.push("dotted named pool edits its literal YAML key");

  await form("api.v1"); await fill("#f-retries", "6"); await click("Review changes"); await wait("Apply as revision");
  await changeElsewhere([{ op: "set", path: "sites[id=inline.test].hsts", value: "max-age=123" }]);
  await click("Apply as revision"); await wait("Another change landed first");
  await click("Review changes"); await wait("Apply as revision"); await click("Apply as revision");
  await page.waitForFunction(() => location.pathname.endsWith("/upstreams"));
  assert.equal((await api("GET", "/api/v1/config/upstream?name=api.v1")).target.value.retries, 6);
  assert.match(fs.readFileSync(file, "utf8"), /hsts: max-age=123/);
  results.push("named-pool field edits rebase without undoing an unrelated concurrent change");

  await form("site:rules.test:rule2.1"); await fill("#f-retries", "6");
  await changeElsewhere([{ op: "set", path: "sites[id=rules.test].plugins", value: [{ rules: [{ match: { path: { prefix: "/new" } }, action: { proxy: { upstream: { backends: [url], retries: 9 } } } }] }] }]);
  const before = fs.readFileSync(file, "utf8");
  await click("Review changes"); await wait("Configuration changed"); await wait("Reload upstream");
  assert.equal(fs.readFileSync(file, "utf8"), before);
  await page.screenshot({ path: path.join(out, "rule-conflict.png"), fullPage: true });
  await click("Reload upstream"); await wait("no longer in the configuration");
  results.push("stale rule edit is refused after plugin indexes move; reload reports removed target");

  await form("site:disposable.test"); await fill("#f-retries", "7"); await click("Review changes"); await wait("Apply as revision");
  await changeElsewhere([{ op: "set", path: "sites[id=disposable.test].upstream", value: { backends: [url], retries: 9 } }]);
  const beforeApply = fs.readFileSync(file, "utf8");
  await click("Apply as revision"); await wait("Reload upstream");
  assert.equal(fs.readFileSync(file, "utf8"), beforeApply);
  await click("Reload upstream"); await page.waitForFunction(() => document.querySelector("#f-retries")?.value === "9");
  results.push("stale URL replacement requires reload and preserves the newer pool");

  await form("inline.test", "site");
  const refs = await page.$$eval("#dl-pools option", (es) => es.map((e) => e.value));
  assert.deepEqual(refs, ["api.v1"]);
  // The site's own backends are rows of scheme, host and port; adding one keeps the pool's
  // other settings. A whole URL typed into a host box is taken apart when the box is left.
  const own = new URL(url);
  assert.equal(await page.$eval("#f-upstream", (e) => e.value), own.hostname);
  assert.equal(await page.$eval('input[aria-label="Backend 1 port"]', (e) => e.value), own.port);
  await click("Add backend");
  await page.keyboard.type(url.replace("127.0.0.1", "127.0.0.2"));
  await apply();
  const inline = (await api("GET", "/api/v1/config/upstream?name=site%3Ainline.test")).target.value;
  assert.deepEqual(inline.backends, [url, url.replace("127.0.0.1", "127.0.0.2")]);
  assert.equal(inline.passive.eject, "17s");
  assert.equal(inline.health_check.interval, "30s");
  results.push("site form edits its own backends as rows, keeps the pool's other settings, suggests only real named pools");

  await form("disposable.test", "site"); await click("Remove"); await click("Review removing disposable.test");
  await wait("Apply as revision"); await click("Apply as revision"); await page.waitForFunction(() => location.pathname.endsWith("/sites"));
  assert.equal(fs.readFileSync(file, "utf8").includes("id: disposable.test"), false);
  assert.equal(fs.readFileSync(file, "utf8").includes("id: inline.test"), true);
  assert.equal(child.exitCode, null);
  const response = await new Promise((resolve, reject) => http.get({ hostname: "127.0.0.1", port: proxyPort, headers: { Host: "inline.test" } }, (r) => { let b = ""; r.on("data", (c) => b += c); r.on("end", () => resolve([r.statusCode, b])); }).on("error", reject));
  assert.deepEqual(response, [200, "backend-ok"]);
  assert.deepEqual(errors, []);
  results.push("site removal deletes only that site's block; local proxy keeps serving");
  fs.writeFileSync(path.join(out, "results.json"), JSON.stringify({ passed: results.length, results, browserErrors: errors }, null, 2));
  console.log(JSON.stringify({ passed: results.length, results, out }, null, 2));
} finally {
  if (browser) await browser.close();
  if (child && child.exitCode === null) {
    const exited = new Promise((r) => child.once("exit", r));
    child.kill("SIGTERM"); await exited;
  }
  fs.closeSync(log);
  await new Promise((r) => backend.close(r));
}
