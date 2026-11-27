// End-to-end console workflows against a running demo. usage: node flows.mjs BASE OUTDIR
// CONSOLE_STATE (the demo's directory) enables the external-edit step.
import { engine, launch } from "./browser.mjs";
import fs from "node:fs";
import path from "node:path";

const [base, out] = process.argv.slice(2);
const state = process.env.CONSOLE_STATE;
fs.mkdirSync(out, { recursive: true });
const browser = await launch();
const results = [];
const errors = [];
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function newPage() {
  const ctx = await browser.createBrowserContext();
  const page = await ctx.newPage();
  page.on("console", (m) => m.type() === "error" && !/status of (401|409|422)/.test(m.text()) && errors.push(m.text()));
  page.on("pageerror", (e) => errors.push(String(e)));
  // A step that fails mid-edit leaves a draft whose "leave the page?" prompt would block
  // every later navigation.
  page.on("dialog", (d) => void d.accept());
  await page.setViewport({ width: 1440, height: 900 });
  return { ctx, page };
}

async function signIn(page, user, pass) {
  await page.goto(base + "/console/", { waitUntil: "networkidle0" });
  await page.type("#si-user", user);
  await page.type("#si-pass", pass);
  await Promise.all([page.waitForSelector(".shell"), page.click("button[type=submit]")]);
}

/**
 * Click the first enabled element under `selector` whose text starts with `text`. A DOM
 * click: a toast that happens to cover the element (they stay a few seconds in a corner)
 * does not take it, and an element Svelte replaces in between is looked up again.
 */
async function clickText(page, selector, text) {
  await page.waitForFunction(
    (sel, t) => {
      const el = [...document.querySelectorAll(sel)].find((e) => e.textContent.trim().startsWith(t) && !e.disabled);
      if (!el) return false;
      el.scrollIntoView({ block: "center" });
      el.click();
      return true;
    },
    { timeout: 10000 },
    selector,
    text,
  );
}

async function waitText(page, text, timeout = 15000) {
  await page.waitForFunction((t) => document.body.textContent.includes(t), { timeout }, text);
}

/** The editor's review says the draft is valid (and offers to apply it). */
async function waitValid(page, timeout = 15000) {
  await page.waitForFunction(() => [...document.querySelectorAll("button")].some((b) => b.textContent.trim().startsWith("Apply as revision")), { timeout });
}

/**
 * Run `fn(view, ...args)` in the page on the editor's CodeMirror view, found the way
 * EditorView.findFromDOM finds it (the console exposes nothing for tests). `fn` is sent as
 * source, so it can use nothing from this file.
 */
async function withView(page, fn, ...args) {
  await page.waitForSelector(".editor .cm-content");
  return page.evaluate(`(${fn})(document.querySelector(".editor .cm-content").cmTile.root.view, ...${JSON.stringify(args)})`);
}

/** The open editor's document. */
function docText(page) {
  return withView(page, (view) => view.state.doc.toString());
}

/** Edit the open editor's draft: the first match of `from` (a regex source) is selected and `to` typed over it. */
async function editDraft(page, from, to) {
  await withView(
    page,
    (view, f) => {
      const m = new RegExp(f, "m").exec(view.state.doc.toString());
      if (!m) throw new Error("no match for " + f);
      view.dispatch({ selection: { anchor: m.index, head: m.index + m[0].length }, scrollIntoView: true });
      view.focus();
    },
    from,
  );
  await page.keyboard.type(to);
}

/** The active configuration, read with the page's session. */
async function current(page) {
  return page.evaluate(async () => (await fetch("/api/v1/config", { cache: "no-store" })).json());
}

/** The first of `options` that `key` does not have in `doc` (so an edit always changes it). */
function fresh(doc, key, options) {
  const v = options.find((o) => !new RegExp(`^\\s*${key}: ${o}$`, "m").test(doc));
  if (!v) throw new Error(`no fresh value for ${key}`);
  return v;
}

/** Another operator's change, applied through the API with the page's session. */
async function applyElsewhere(page, from, to) {
  return page.evaluate(
    async (f, t) => {
      const s = await (await fetch("/api/v1/auth/session")).json();
      const c = await (await fetch("/api/v1/config", { cache: "no-store" })).json();
      const r = await fetch("/api/v1/config/apply", {
        method: "POST",
        headers: { "Content-Type": "application/json", "X-CSRF-Token": s.csrf_token, "Idempotency-Key": crypto.randomUUID() },
        body: JSON.stringify({ base_revision: c.revision, document: c.document.replace(new RegExp(f, "m"), t) }),
      });
      const j = await r.json();
      if (!r.ok || j.operation.state !== "active") throw new Error(JSON.stringify(j));
      return j.operation.result_revision;
    },
    from,
    to,
  );
}

/** End the page's session from another one (as an administrator would, or an expiry). */
async function endSessionOf(page, from) {
  const id = await page.evaluate(async () => (await (await fetch("/api/v1/auth/sessions")).json()).sessions.find((x) => x.current).id);
  await from.evaluate(async (sid) => {
    const s = await (await fetch("/api/v1/auth/session")).json();
    const r = await fetch(`/api/v1/auth/sessions/${sid}`, { method: "DELETE", headers: { "X-CSRF-Token": s.csrf_token } });
    if (!r.ok) throw new Error("could not end the session: " + r.status);
  }, id);
}

/**
 * Let the page's next request to a URL ending in `suffix` reach conduit, then drop the
 * answer before the page sees it (a lost response): the page's fetch is wrapped, so this
 * works in every browser. Records the idempotency key of that request and of later ones.
 */
async function loseNextAnswer(page, suffix) {
  await page.evaluate((sfx) => {
    const real = window.__realFetch ?? (window.__realFetch = window.fetch);
    window.__lost = null;
    window.__keys = [];
    window.fetch = async (input, init) => {
      const url = typeof input === "string" ? input : input.url;
      if (url.endsWith(sfx)) {
        const key = init?.headers?.["Idempotency-Key"];
        window.__keys.push(key);
        if (!window.__lost) {
          const r = await real(input, init);
          window.__lost = { key, status: r.status };
          throw new TypeError("network error (answer dropped by the test)");
        }
      }
      return real(input, init);
    };
  }, suffix);
  return {
    done: page.waitForFunction(() => window.__lost !== null, { timeout: 30000 }),
    seen: () => page.evaluate(() => window.__lost),
    keys: () => page.evaluate(() => window.__keys),
  };
}

// CONSOLE_ONLY=regex runs only the matching steps (and signing in).
const only = process.env.CONSOLE_ONLY ? new RegExp(process.env.CONSOLE_ONLY) : null;

async function step(name, fn) {
  if (only && !only.test(name) && !/^(sign in|wrong password)/.test(name)) return;
  try {
    await page.bringToFront();
    await fn();
    results.push(`ok   ${name}`);
  } catch (e) {
    results.push(`FAIL ${name}: ${String(e).split("\n")[0]}`);
    const file = "fail-" + name.replace(/[^a-z0-9]+/gi, "-").slice(0, 60) + ".png";
    await page.screenshot({ path: path.join(out, file), fullPage: true }).catch(() => {});
  }
}

const { page } = await newPage();

await step("wrong password is refused with a message", async () => {
  await page.goto(base + "/console/", { waitUntil: "networkidle0" });
  await page.type("#si-user", "root");
  await page.type("#si-pass", "not the password");
  await page.click("button[type=submit]");
  await waitText(page, "Wrong username or password");
});

// The revision active when the run starts; the rollback step returns to it.
let startRevision = 0;

await step("sign in", async () => {
  await page.$eval("#si-pass", (e) => (e.value = ""));
  await page.type("#si-pass", "admin password 1");
  await Promise.all([page.waitForSelector(".shell"), page.click("button[type=submit]")]);
  startRevision = (await current(page)).revision;
});

await step("edit → validate → apply", async () => {
  await page.goto(base + "/console/configuration/edit", { waitUntil: "networkidle0" });
  // A size the document does not have, so the edit always changes a line.
  const t = Date.now() % 80;
  const size = fresh((await current(page)).document, "max_object_size", [`${13 + t}m`, `${93 + t}m`]);
  await editDraft(page, "max_object_size: \\w+", `max_object_size: ${size}`);
  await waitText(page, "1 line changed");
  await clickText(page, "button", "Validate");
  await waitValid(page);
  await page.screenshot({ path: path.join(out, "flow-review.png"), fullPage: true });
  await clickText(page, "button", "Apply as revision");
  await page.waitForFunction(() => location.pathname.endsWith("/configuration") && location.search.includes("rev="), { timeout: 20000 });
  await waitText(page, "Applied as revision");
  await waitText(page, `max_object_size: ${size}`);
  await page.screenshot({ path: path.join(out, "flow-applied.png"), fullPage: true });
});

await step("invalid configuration is explained", async () => {
  await page.goto(base + "/console/configuration/edit", { waitUntil: "networkidle0" });
  await editDraft(page, "max_object_size: \\w+", "max_object_size: lots");
  // Ctrl+Enter validates from the editor.
  await page.keyboard.down("Control");
  await page.keyboard.press("Enter");
  await page.keyboard.up("Control");
  await waitText(page, "Not a valid configuration");
  await page.waitForSelector(".editor .cm-line.cm-err");
  await page.screenshot({ path: path.join(out, "flow-invalid.png"), fullPage: true });
  await page.$eval(".editor .cm-content", (e) => e.blur());
  await clickText(page, "button", "Go to line");
  const atLine = await withView(page, (view) => ({ focused: view.hasFocus, text: view.state.doc.lineAt(view.state.selection.main.head).text }));
  if (!atLine.focused || !atLine.text.includes("lots")) throw new Error("cursor not on the error line: " + JSON.stringify(atLine));
  // Ctrl+F opens the search panel; Escape closes it, then leaves the editor.
  await page.keyboard.down("Control");
  await page.keyboard.press("f");
  await page.keyboard.up("Control");
  await page.waitForSelector(".editor .cm-search input[name=search]");
  await page.keyboard.press("Escape");
  await page.waitForFunction(() => !document.querySelector(".editor .cm-search"));
  await page.keyboard.press("Escape");
  if (await withView(page, (view) => view.hasFocus)) throw new Error("Escape should leave the editor");
  await clickText(page, "button", "Discard");
  await waitText(page, "No changes");
});

await step("two editors: a newer revision is merged into the draft", async () => {
  await page.goto(base + "/console/configuration/edit", { waitUntil: "networkidle0" });
  const doc0 = (await current(page)).document;
  const mine = fresh(doc0, "max_object_size", ["24m", "25m"]);
  const retries = fresh(doc0, "retries", ["2", "3"]);
  await editDraft(page, "max_object_size: \\w+", `max_object_size: ${mine}`);
  const other = await newPage();
  await signIn(other.page, "root", "admin password 1");
  // The console polls only while visible; Firefox hides background tabs.
  await page.bringToFront();
  const theirs = await applyElsewhere(other.page, "retries: \\d+", `retries: ${retries}`);
  await other.ctx.close();
  await clickText(page, "button", "Validate");
  await waitText(page, `Revision ${theirs} landed since revision`);
  await clickText(page, "button", `Base on ${theirs}`);
  await waitValid(page);
  const counts = await page.$$eval(".chips .tag", (t) => t.map((x) => x.textContent));
  if (!counts.includes("+1") || !counts.includes("−1")) throw new Error("review should show only the draft's change: " + counts.join(" "));
  await page.screenshot({ path: path.join(out, "flow-merged.png"), fullPage: true });
  await clickText(page, "button", "Apply as revision");
  await waitText(page, "Applied as revision");
  const doc = (await current(page)).document;
  if (!doc.includes(`max_object_size: ${mine}`) || !doc.includes(`retries: ${retries}`)) throw new Error("a change was lost in the merge");
});

await step("two editors: the same line is a marked conflict, never applied blindly", async () => {
  await page.goto(base + "/console/configuration/edit", { waitUntil: "networkidle0" });
  const doc0 = (await current(page)).document;
  const mine = fresh(doc0, "max_object_size", ["32m", "33m"]);
  const theirsSize = fresh(doc0, "max_object_size", ["48m", "49m"]);
  await editDraft(page, "max_object_size: \\w+", `max_object_size: ${mine}`);
  const other = await newPage();
  await signIn(other.page, "root", "admin password 1");
  // The console polls only while visible; Firefox hides background tabs.
  await page.bringToFront();
  const theirs = await applyElsewhere(other.page, "max_object_size: \\w+", `max_object_size: ${theirsSize}`);
  await other.ctx.close();
  await clickText(page, "button", "Validate");
  await clickText(page, "button", `Base on ${theirs}`);
  await waitText(page, `Your draft and revision ${theirs} change the same lines`);
  const marked = await docText(page);
  if (!marked.includes("<<<<<<< your draft") || !marked.includes(`>>>>>>> revision ${theirs}`)) throw new Error("no conflict markers");
  await page.waitForSelector(".editor .cm-line.cm-conflict");
  await page.screenshot({ path: path.join(out, "flow-conflict.png"), fullPage: true });
  await clickText(page, "button", "Validate");
  await waitText(page, "Conflict markers left in the draft");
  // Resolve: keep the draft's side.
  await withView(page, (view) => {
    const text = view.state.doc.toString();
    const kept = text.replace(/^<{7} your draft\n([\s\S]*?)^={7}\n[\s\S]*?^>{7} .*\n/m, "$1");
    view.dispatch({ changes: { from: 0, to: text.length, insert: kept }, userEvent: "input" });
  });
  await clickText(page, "button", "Validate");
  await waitValid(page);
  await clickText(page, "button", "Apply as revision");
  await waitText(page, "Applied as revision");
  const doc = (await current(page)).document;
  if (!doc.includes(`max_object_size: ${mine}`) || doc.includes(`max_object_size: ${theirsSize}`) || doc.includes("<<<<<<<")) throw new Error("conflict resolved wrongly");
});

await step("an apply whose answer is lost is retried, not repeated", async () => {
  await page.goto(base + "/console/configuration/edit", { waitUntil: "networkidle0" });
  const { revision: before, document: doc0 } = await current(page);
  await editDraft(page, "max_object_size: \\w+", `max_object_size: ${fresh(doc0, "max_object_size", ["10m", "11m"])}`);
  await clickText(page, "button", "Validate");
  await waitValid(page);
  const lose = await loseNextAnswer(page, "/api/v1/config/apply");
  await clickText(page, "button", "Apply as revision");
  await lose.done;
  await waitText(page, "conduit did not answer");
  const landed = (await current(page)).revision;
  const seen = await lose.seen();
  if (!(landed > before) || seen.status !== 200) throw new Error(`the first attempt should have applied (${before} → ${landed}, ${seen.status})`);
  await page.screenshot({ path: path.join(out, "flow-lost-answer.png"), fullPage: true });
  await clickText(page, "button", "Apply again");
  await waitText(page, `Applied as revision ${landed}`);
  if ((await current(page)).revision !== landed) throw new Error("applied twice");
  const keys = await lose.keys();
  if (keys.length !== 2 || keys[1] !== seen.key) throw new Error("the retry used another idempotency key: " + keys.join(", "));
});

await step("a rollback whose answer is lost is retried, not repeated", async () => {
  const target = (await current(page)).revision - 1;
  await page.goto(base + `/console/configuration?rev=${target}`, { waitUntil: "networkidle0" });
  const lose = await loseNextAnswer(page, "/rollback");
  await clickText(page, "button", `Roll back to ${target}`);
  await clickText(page, "button", `Roll back to ${target} now`);
  await lose.done;
  await waitText(page, "conduit did not answer");
  const landed = (await current(page)).revision;
  const seen = await lose.seen();
  await page.waitForFunction((t) => [...document.querySelectorAll("button")].some((b) => b.textContent.trim() === `Roll back to ${t}` && !b.disabled), {}, target);
  await clickText(page, "button", `Roll back to ${target}`);
  await clickText(page, "button", `Roll back to ${target} now`);
  await waitText(page, `Revision ${landed} is active`);
  if ((await current(page)).revision !== landed) throw new Error("rolled back twice");
  const keys = await lose.keys();
  if (keys.length !== 2 || keys[1] !== seen.key) throw new Error("the retry used another idempotency key: " + keys.join(", "));
});

await step("a draft survives an expired session, for the same account only", async () => {
  await page.goto(base + "/console/configuration/edit", { waitUntil: "networkidle0" });
  const kept = fresh((await current(page)).document, "max_object_size", ["12m", "14m"]);
  await editDraft(page, "max_object_size: \\w+", `max_object_size: ${kept}`);
  await waitText(page, "1 line changed");
  const other = await newPage();
  await signIn(other.page, "root", "admin password 1");
  // The console polls only while visible; Firefox hides background tabs.
  await page.bringToFront();
  await endSessionOf(page, other.page);
  await page.waitForSelector("#si-user", { timeout: 20000 });
  await waitText(page, "Session ended");
  await page.type("#si-user", "root");
  await page.type("#si-pass", "admin password 1");
  await Promise.all([page.waitForSelector(".editor .cm-content"), page.click("button[type=submit]")]);
  await waitText(page, "1 line changed");
  if (!(await docText(page)).includes(`max_object_size: ${kept}`)) throw new Error("draft lost");
  // Another account signing in on this page does not get it.
  await endSessionOf(page, other.page);
  await page.waitForSelector("#si-user", { timeout: 20000 });
  await page.type("#si-user", "bob");
  await page.type("#si-pass", "viewer password 1");
  await Promise.all([page.waitForSelector(".editor .cm-content"), page.click("button[type=submit]")]);
  await waitText(page, "No changes");
  if ((await docText(page)).includes(`max_object_size: ${kept}`)) throw new Error("draft shown to another account");
  await page.goto(base + "/console/account", { waitUntil: "networkidle0" });
  await clickText(page, "button", "Sign out");
  await clickText(page, "dialog.ask[open] button", "Sign out");
  await page.waitForSelector("#si-user");
  await page.type("#si-user", "root");
  await page.type("#si-pass", "admin password 1");
  await Promise.all([page.waitForSelector(".shell"), page.click("button[type=submit]")]);
  await other.ctx.close();
});

/** Fill a form field by its label text. */
async function fillField(page, label, value) {
  await page.evaluate(
    (l, v) => {
      const lab = [...document.querySelectorAll("form label")].find((x) => x.textContent.replace("*", "").trim() === l);
      if (!lab) throw new Error("no field " + l);
      const el = document.getElementById(lab.htmlFor);
      el.value = v;
      el.dispatchEvent(new Event("input", { bubbles: true }));
      el.dispatchEvent(new Event("change", { bubbles: true }));
    },
    label,
    value,
  );
}

/** Pick an option of a form's dropdown by its label and the option's words. */
async function chooseField(page, label, option) {
  const id = await page.evaluate((l) => [...document.querySelectorAll("form label")].find((x) => x.textContent.replace("*", "").trim() === l)?.htmlFor, label);
  if (!id) throw new Error("no field " + label);
  await page.click(`#${id}`);
  await page.waitForSelector('[role="listbox"]');
  await page.evaluate((o) => {
    const opt = [...document.querySelectorAll('[role="listbox"] [role="option"]')].find((x) => x.textContent.trim() === o);
    if (!opt) throw new Error("no option " + o);
    opt.click();
  }, option);
  await page.waitForFunction((i, o) => document.getElementById(i)?.textContent.includes(o), {}, id, option);
}

await step("a site's fields are edited through its form", async () => {
  await page.goto(base + "/console/sites?s=portal", { waitUntil: "networkidle0" });
  await clickText(page, "a.btn", "Edit");
  await page.waitForFunction(() => location.pathname.endsWith("/configuration/form"));
  await waitText(page, "Site portal");
  // A wrong value is explained at its field and nothing is sent.
  await fillField(page, "Body limit", "lots");
  await clickText(page, "button", "Review changes");
  await waitText(page, "Body limit is a size such as");
  const hsts = `max-age=${100 + (Date.now() % 1000)}`;
  await fillField(page, "Body limit", "");
  await fillField(page, "HSTS", hsts);
  await clickText(page, "button", "Review changes");
  await waitValid(page);
  const diff = await page.$eval("[aria-label^='Diff of the change']", (e) => e.textContent);
  if (!diff.includes(`hsts: ${hsts}`)) throw new Error("diff lacks the change: " + diff);
  await page.screenshot({ path: path.join(out, "flow-form-review.png"), fullPage: true });
  await clickText(page, "button", "Apply as revision");
  await waitText(page, "Applied as revision");
  await page.waitForFunction(() => location.pathname.endsWith("/sites"));
  const doc = (await current(page)).document;
  if (!doc.includes(`    hsts: ${hsts}\n`)) throw new Error("not in the document");
});

await step("a new pool is added through a form", async () => {
  await page.goto(base + "/console/upstreams", { waitUntil: "networkidle0" });
  await clickText(page, "a.btn", "Add pool");
  await waitText(page, "New upstream pool");
  const name = "extra" + (Date.now() % 100000);
  await page.type("#f-name", name);
  // Backends are rows: a URL each, a weight beside it.
  await page.type("#f-backends", "http://127.0.0.1:18482");
  await clickText(page, "button", "Add backend");
  await page.keyboard.type("http://127.0.0.1:18481");
  await page.$eval('input[aria-label="Backend 2 weight"]', (el) => {
    el.value = "2";
    el.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await chooseField(page, "Balance", "least_conn");
  await clickText(page, "button", "Review changes");
  await waitValid(page);
  await clickText(page, "button", "Apply as revision");
  await waitText(page, "Applied as revision");
  await page.waitForFunction(() => location.pathname.endsWith("/upstreams"));
  await waitText(page, name);
  const doc = (await current(page)).document;
  // Longer than a line: its keys on lines of their own, the backends list still fits on one.
  if (!doc.includes(`  ${name}:\n    backends: [http://127.0.0.1:18482, { url: http://127.0.0.1:18481, weight: 2 }]\n    balance: least_conn\n`)) throw new Error("pool not written as expected:\n" + doc);
});

await step("a form carries its fields over a change made meanwhile", async () => {
  await page.goto(base + "/console/configuration/form?section=upstream&id=web", { waitUntil: "networkidle0" });
  await waitText(page, "Upstream pool web");
  const doc0 = (await current(page)).document;
  const retries = fresh(doc0, "retries", ["4", "5"]);
  await fillField(page, "Retries", retries);
  await clickText(page, "button", "Review changes");
  await waitValid(page);
  // Someone else changes another setting before this one applies.
  const other = await newPage();
  await signIn(other.page, "root", "admin password 1");
  await page.bringToFront();
  const size = fresh(doc0, "max_object_size", ["17m", "18m"]);
  await applyElsewhere(other.page, "max_object_size: \\w+", `max_object_size: ${size}`);
  await other.ctx.close();
  await clickText(page, "button", "Apply as revision");
  await waitText(page, "Another change landed first");
  await clickText(page, "button", "Review changes");
  await waitValid(page);
  await clickText(page, "button", "Apply as revision");
  await waitText(page, "Applied as revision");
  const doc = (await current(page)).document;
  if (!doc.includes(`retries: ${retries}`) || !doc.includes(`max_object_size: ${size}`)) throw new Error("a change was lost");
});

if (state) {
  await step("an external file edit is never overwritten by an older draft", async () => {
    const file = path.join(state, "conduit.yaml");
    await page.goto(base + "/console/configuration/edit", { waitUntil: "networkidle0" });
    const { revision: before, document: doc0 } = await current(page);
    const mine = fresh(doc0, "max_object_size", ["20m", "21m"]);
    await editDraft(page, "max_object_size: \\w+", `max_object_size: ${mine}`);
    const note = `# edited by hand ${Date.now()}`;
    // As an editor would: on a line of its own, even when the file has no final newline
    // (a document applied without one is written without one).
    fs.appendFileSync(file, (fs.readFileSync(file, "utf8").endsWith("\n") ? "" : "\n") + note + "\n");
    await clickText(page, "button", "Validate");
    // Validation may come before the watcher records the edit; the apply may not.
    try {
      await waitValid(page, 3000);
      await clickText(page, "button", "Apply as revision");
    } catch {
      // Already refused at validation.
    }
    await page.waitForFunction(() => /changed outside management|landed since/.test(document.body.textContent), { timeout: 15000 });
    await page.waitForFunction(async (b) => (await (await fetch("/api/v1/config", { cache: "no-store" })).json()).revision > b, { timeout: 30000, polling: 500 }, before);
    const external = (await current(page)).revision;
    // No reload: the draft lives in the page. The editor learns of the revision by polling.
    await waitText(page, `Revision ${external} landed since you started`, 20000);
    await clickText(page, "button", `Base on ${external}`);
    await page.waitForFunction((x) => document.querySelector(".chips .chip")?.textContent.includes(String(x)), {}, external);
    await waitValid(page);
    await clickText(page, "button", "Apply as revision");
    await waitText(page, "Applied as revision");
    const doc = (await current(page)).document;
    if (!doc.includes(note) || !doc.includes(`max_object_size: ${mine}`)) throw new Error("the external edit or the draft was lost");
  });
}

await step("roll back with in-place confirmation", async () => {
  await page.goto(base + "/console/configuration", { waitUntil: "networkidle0" });
  const target = startRevision;
  await page.waitForSelector(".arow.btnrow .id.strong");
  await page.$$eval(".arow.btnrow", (rows, t) => rows.find((r) => r.querySelector(".id.strong")?.textContent.trim() === String(t))?.click(), target);
  await waitText(page, `Revision ${target}`);
  await clickText(page, "button", `Roll back to ${target}`);
  await waitText(page, `Roll back to ${target} now`);
  await page.screenshot({ path: path.join(out, "flow-rollback-armed.png") });
  await clickText(page, "button", `Roll back to ${target} now`);
  await waitText(page, `Rolled back to ${target}`, 20000);
});

await step("a row is picked by a click anywhere on it", async () => {
  await page.goto(base + "/console/certificates", { waitUntil: "networkidle0" });
  const name = await page.$eval("tbody.pick tr:last-child .rowbtn", (b) => b.textContent.trim());
  await page.click("tbody.pick tr:last-child td.st");
  await page.waitForFunction((n) => new URLSearchParams(location.search).get("c") === n, {}, name);
  await page.goto(base + "/console/cache", { waitUntil: "networkidle0" });
  const site = await page.$eval("tbody.pick tr:first-child a.rowlink", (a) => a.textContent.trim());
  await page.click("tbody.pick tr:first-child td[data-l=TTL]");
  await page.waitForFunction((x) => location.pathname.endsWith("/sites") && new URLSearchParams(location.search).get("s") === x, {}, site);
});

await step("purge a cached site", async () => {
  await page.goto(base + "/console/cache", { waitUntil: "networkidle0" });
  await clickText(page, "button", "Purge");
  await waitText(page, "Purge portal");
  await clickText(page, "button", "Purge portal");
  await waitText(page, "Purged portal");
});

await step("add a user, create and revoke a token", async () => {
  await page.goto(base + "/console/access", { waitUntil: "networkidle0" });
  const name = "carol" + Date.now().toString().slice(-5);
  await clickText(page, "button", "Add");
  await page.type("#nu-name", name);
  await page.type("#nu-pass", "short");
  await clickText(page, "button", "Add user");
  await waitText(page, "Passwords are 12 to 256 bytes");
  await page.type("#nu-pass", " but now long enough");
  await clickText(page, "button", "Add user");
  await waitText(page, `Added ${name}`);
  await clickText(page, "button", "Create");
  await page.type("#nt-name", "e2e-" + name);
  await clickText(page, "button", "Create token");
  await waitText(page, "shown once");
  const token = await page.$eval(".notice.n-ember .id.wrap-any", (e) => e.textContent);
  if (!token.startsWith("cdt_")) throw new Error("token not shown");
  await page.screenshot({ path: path.join(out, "flow-token.png"), fullPage: true });
  await clickText(page, "button", "Done");
  await page.waitForFunction(() => !document.querySelector(".notice.n-ember"));
  const row = `e2e-${name}`;
  await page.evaluate((r) => {
    const tr = [...document.querySelectorAll("tr")].find((t) => t.textContent.includes(r));
    tr.querySelector("button.danger").click();
  }, row);
  await waitText(page, `Revoke ${row}`);
  await clickText(page, "button", `Revoke ${row}`);
  await waitText(page, `Revoked ${row}`);
});

await step("end another session from Account", async () => {
  const other = await newPage();
  await signIn(other.page, "root", "admin password 1");
  // The console polls only while visible; Firefox hides background tabs.
  await page.bringToFront();
  await page.goto(base + "/console/account", { waitUntil: "networkidle0" });
  await page.waitForSelector(".tbl");
  const before = await page.$$eval("button.danger", (b) => b.length);
  if (before < 1) throw new Error("no other session listed");
  await page.$$eval("button.danger", (b) => b[0].click());
  await page.waitForFunction(() => [...document.querySelectorAll("button")].some((b) => b.textContent.startsWith("End ")));
  await clickText(page, "button", "End ");
  await waitText(page, "Ended the session");
  // The other browser learns at its next request that its session ended.
  await other.page.reload({ waitUntil: "networkidle0" });
  await other.page.waitForSelector("#si-user");
  await other.ctx.close();
});

await step("an expired session returns to sign-in, saying so", async () => {
  const other = await newPage();
  await signIn(other.page, "root", "admin password 1");
  // The console polls only while visible; Firefox hides background tabs.
  await page.bringToFront();
  await page.goto(base + "/console/account", { waitUntil: "networkidle0" });
  await page.waitForSelector(".tbl button.danger");
  await page.$$eval("button.danger", (b) => b[0].click());
  await clickText(page, "button", "End ");
  await waitText(page, "Ended the session");
  // No reload: the open console notices at its next poll.
  await other.page.bringToFront();
  await other.page.waitForSelector("#si-user", { timeout: 20000 });
  await waitText(other.page, "Session ended");
  await other.ctx.close();
});

await step("a viewer sees no admin screens and is refused them", async () => {
  const v = await newPage();
  await signIn(v.page, "bob", "viewer password 1");
  const nav = await v.page.$$eval("a.nav .lb", (e) => e.map((x) => x.textContent));
  if (nav.includes("Audit") || nav.includes("Access")) throw new Error("admin nav shown: " + nav.join(","));
  await v.page.goto(base + "/console/access", { waitUntil: "networkidle0" });
  await waitText(v.page, "Admins only");
  await v.page.goto(base + "/console/configuration", { waitUntil: "networkidle0" });
  const edit = await v.page.$$eval("a.btn.pri", (e) => e.length);
  if (edit) throw new Error("Edit offered to a viewer");
  await v.ctx.close();
});

await step("security tabs read their data once, not in a loop", async () => {
  await page.goto(base + "/console/security", { waitUntil: "networkidle0" });
  for (const [tab, api] of [["Rate Limiting", "/security/limits"], ["Bot & Policy", "/security/bots"]]) {
    let n = 0;
    const count = (r) => r.url().includes(api) && n++;
    page.on("request", count);
    await page.evaluate((t) => [...document.querySelectorAll("[role=tab]")].find((b) => b.textContent.trim() === t).click(), tab);
    await page.waitForSelector(".fig b");
    await new Promise((r) => setTimeout(r, 3000));
    page.off("request", count);
    if (n !== 1) throw new Error(`${tab}: ${n} requests in 3 s, expected 1`);
  }
});

await step("sign out asks first", async () => {
  await page.goto(base + "/console/account", { waitUntil: "networkidle0" });
  await page.$$eval("button", (bs) => bs.find((b) => b.textContent.trim().startsWith("Sign out"))?.focus());
  await page.keyboard.press("Enter");
  await page.waitForSelector("dialog.ask[open]");
  if (!(await page.evaluate(() => document.activeElement?.classList.contains("ask-ok")))) throw new Error("dialog did not open on its confirm button");
  await page.keyboard.press("Escape");
  await page.waitForFunction(() => !document.querySelector("dialog.ask")?.children.length);
  await page.waitForFunction(() => document.activeElement?.textContent.trim().startsWith("Sign out"));
  if (!(await page.evaluate(() => !!document.querySelector(".shell")))) throw new Error("Escape signed out");
  await clickText(page, "button", "Sign out");
  await clickText(page, "dialog.ask[open] button", "Sign out");
  await page.waitForSelector("#si-user");
});

await browser.close();
console.log(`${engine}\n` + results.join("\n"));
if (errors.length) console.log("console errors:\n  " + errors.join("\n  "));
if (results.some((r) => r.startsWith("FAIL")) || errors.length) process.exitCode = 1;
