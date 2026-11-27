// Single sign-on through a real provider into a running conduit: the console's button, the
// provider's own login page, the role from its claims, refusal without a role, and signing
// out at the provider too.
//
//   scripts/oidc-providers.py up zitadel|authentik DIR && scripts/console-demo.sh DIR
//   node e2e/sso.mjs BASE DIR OUTDIR          (DIR holds oidc.json)
import fs from "node:fs";
import path from "node:path";
import { engine, launch } from "./browser.mjs";

const [base, dir, out = "e2e/shots/sso"] = process.argv.slice(2);
const info = JSON.parse(fs.readFileSync(path.join(dir, "oidc.json"), "utf8"));
fs.mkdirSync(out, { recursive: true });
const browser = await launch();
const results = [];
const errors = [];

async function step(name, page, fn) {
  try {
    await fn();
    results.push(`ok   ${name}`);
  } catch (e) {
    results.push(`FAIL ${name}: ${String(e).split("\n")[0]}`);
    await page.screenshot({ path: path.join(out, `fail-${info.provider}-${name.replace(/[^a-z0-9]+/gi, "-").slice(0, 50)}.png`), fullPage: true }).catch(() => {});
  }
}

const waitText = (page, t, timeout = 20000) => page.waitForFunction((x) => document.body.textContent.includes(x), { timeout }, t);
const atConsole = (page) => page.waitForFunction((b) => location.href.startsWith(b + "/console/"), { timeout: 30000 }, base);

/** The provider's login page, filled in like a person would. */
async function providerLogin(page, who) {
  await page.waitForFunction((b) => !location.href.startsWith(b), { timeout: 20000 }, base);
  if (info.provider === "zitadel") {
    await page.waitForSelector("#loginName", { timeout: 20000 });
    await page.type("#loginName", who.username);
    await Promise.all([page.waitForNavigation(), page.click("#submit-button")]);
    await page.waitForSelector("#password", { timeout: 20000 });
    await page.type("#password", who.password);
    await Promise.all([page.waitForNavigation(), page.click("#submit-button")]);
  } else {
    // Authentik's flow executor renders inside shadow roots.
    // Locators wait for a visible, stable element and retry: the stages re-render.
    await page.locator(">>> input[name='uidField']").setTimeout(30000).fill(who.username);
    await page.keyboard.press("Enter");
    // The password stage keeps animating, which a locator never sees as stable: focus the
    // field itself and type.
    // It also re-renders once after it appears, taking the focus: let it settle, type, and
    // set the value directly if keys still went elsewhere.
    const pass = await page.waitForSelector(">>> input[type='password']", { visible: true, timeout: 30000 });
    await new Promise((r) => setTimeout(r, 800));
    await pass.evaluate((el) => el.focus());
    await page.keyboard.type(who.password);
    await pass.evaluate((el, v) => {
      if (el.value !== v) {
        el.value = v;
        el.dispatchEvent(new Event("input", { bubbles: true, composed: true }));
      }
      el.focus();
    }, who.password);
    await page.keyboard.press("Enter");
    // Still on the stage after a moment: press its button.
    await new Promise((r) => setTimeout(r, 1500));
    if (!page.url().startsWith(base)) {
      const button = await page.$(">>> button[type='submit']");
      await button?.evaluate((b) => b.click()).catch(() => {});
    }
  }
  // Prompts a provider may put in between (set up a second factor: skip it in the test).
  for (let i = 0; i < 5; i++) {
    if (page.url().startsWith(base)) return;
    const skipped = await page
      .evaluate(() => {
        const b = [...document.querySelectorAll("button, input[type=submit], a")].find((e) => /^(skip|not now|later)$/i.test((e.textContent || e.value || "").trim()));
        b?.click();
        return !!b;
      })
      .catch(() => false);
    if (!skipped) break;
    await page.waitForNavigation({ timeout: 10000 }).catch(() => {});
  }
}

const ctx = await browser.createBrowserContext();
const page = await ctx.newPage();
page.on("pageerror", (e) => errors.push(String(e)));
await page.setViewport({ width: 1280, height: 860 });

await step("the sign-in screen offers the provider", page, async () => {
  await page.goto(base + "/console/sites", { waitUntil: "networkidle0" });
  await waitText(page, `Sign in with ${info.label}`);
  await page.screenshot({ path: path.join(out, `${info.provider}-sign-in.png`) });
});

await step("an administrator at the provider signs in as admin", page, async () => {
  await Promise.all([page.waitForNavigation(), page.$$eval("a.btn", (as, l) => as.find((a) => a.textContent.includes(l))?.click(), `Sign in with ${info.label}`)]);
  await providerLogin(page, info.people.admin);
  await atConsole(page);
  await page.waitForSelector(".shell", { timeout: 20000 });
  if (!page.url().endsWith("/console/sites")) throw new Error("did not return to the page it started from: " + page.url());
  const me = await page.evaluate(async () => (await fetch("/api/v1/auth/session")).json());
  if (me.role !== "admin" || me.sso !== true) throw new Error("session: " + JSON.stringify(me));
  const nav = await page.$$eval("a.nav .lb", (e) => e.map((x) => x.textContent));
  if (!nav.includes("Access")) throw new Error("no admin navigation");
  await page.screenshot({ path: path.join(out, `${info.provider}-signed-in.png`) });
});

await step("the account's password belongs to the provider", page, async () => {
  await page.goto(base + "/console/account", { waitUntil: "networkidle0" });
  await waitText(page, "signs in through single sign-on");
  if (await page.$("#pw-now")) throw new Error("password form shown for an SSO account");
});

await step("the audit log records the sign-in with issuer and subject", page, async () => {
  const a = await page.evaluate(async () => (await fetch("/api/v1/audit?action=auth.login&outcome=ok&limit=5")).json());
  if (!a.audit.some((r) => r.detail?.method === "oidc" && r.target.startsWith(`oidc:`))) throw new Error(JSON.stringify(a.audit[0]));
});

await step("signing out ends the provider's session too", page, async () => {
  await page.goto(base + "/console/account", { waitUntil: "networkidle0" });
  await Promise.all([
    page.waitForNavigation({ timeout: 30000 }),
    page
      .$$eval("button", (bs) => bs.find((b) => b.textContent.trim().startsWith("Sign out"))?.click())
      .then(() => page.waitForSelector("dialog.ask[open] .ask-ok"))
      .then((b) => b.click()),
  ]);
  // The provider may show a confirmation before it sends the browser back.
  for (let i = 0; i < 3 && !page.url().startsWith(base); i++) {
    await page
      .evaluate(() => [...document.querySelectorAll("button, input[type=submit]")].find((e) => /log ?out|sign ?out|continue|yes/i.test(e.textContent || e.value || ""))?.click())
      .catch(() => {});
    await page.waitForNavigation({ timeout: 15000 }).catch(() => {});
  }
  await atConsole(page);
  await page.waitForSelector("#si-user", { timeout: 20000 });
  // Signing in again asks the provider for credentials: its session is gone.
  await Promise.all([page.waitForNavigation(), page.$$eval("a.btn", (as, l) => as.find((a) => a.textContent.includes(l))?.click(), `Sign in with ${info.label}`)]);
  await page.waitForFunction((b) => !location.href.startsWith(b), { timeout: 20000 }, base);
  // A login form, or ZITADEL's account list marking the account "Signed out".
  if (info.provider === "zitadel") {
    await page.waitForFunction(() => !!document.querySelector("#loginName, #password") || /signed out/i.test(document.body.textContent), { timeout: 20000 });
  } else {
    await page.waitForSelector(">>> input[name='uidField'], >>> input[type='password']", { visible: true, timeout: 20000 });
  }
  if (page.url().startsWith(base)) throw new Error("signed in again without the provider asking");
  await page.screenshot({ path: path.join(out, `${info.provider}-after-logout.png`) });
});

const fresh = await (await browser.createBrowserContext()).newPage();
fresh.on("pageerror", (e) => errors.push(String(e)));
await fresh.setViewport({ width: 1280, height: 860 });
await step("a person without a role at the provider is refused", fresh, async () => {
  await fresh.goto(base + "/console/", { waitUntil: "networkidle0" });
  await Promise.all([fresh.waitForNavigation(), fresh.$$eval("a.btn", (as, l) => as.find((a) => a.textContent.includes(l))?.click(), `Sign in with ${info.label}`)]);
  await providerLogin(fresh, info.people.nobody);
  await atConsole(fresh);
  await waitText(fresh, "Your account has no role in conduit");
  if (fresh.url().includes("sso_error")) throw new Error("the error stays in the address bar");
  await fresh.screenshot({ path: path.join(out, `${info.provider}-no-role.png`) });
});

// Regression (16 Nov 2026): a console opened while signed in never received the signed-out
// answer, so when the session ended the sign-in screen fell back to its defaults: a password
// form (refused from a browser under password_login: loopback) and no single sign-on button.
const ended = await (await browser.createBrowserContext()).newPage();
ended.on("pageerror", (e) => errors.push(String(e)));
await ended.setViewport({ width: 1280, height: 860 });
await step("after the session ends, sign-in offers the provider again", ended, async () => {
  await ended.goto(base + "/console/sites", { waitUntil: "networkidle0" });
  await Promise.all([ended.waitForNavigation(), ended.$$eval("a.btn", (as, l) => as.find((a) => a.textContent.includes(l))?.click(), `Sign in with ${info.label}`)]);
  await providerLogin(ended, info.people.admin);
  await atConsole(ended);
  await ended.waitForSelector(".shell", { timeout: 20000 });
  // End the session under the open console (as an expiry or a revocation does).
  await ended.deleteCookie(...(await ended.cookies(base)));
  // The next request the console makes answers 401, which ends the session in place.
  await ended.$$eval("a.nav", (as) => as.find((a) => a.textContent.includes("Access"))?.click());
  await waitText(ended, "Session ended");
  await waitText(ended, `Sign in with ${info.label}`);
  await ended.screenshot({ path: path.join(out, `${info.provider}-session-ended.png`) });
});

await browser.close();
console.log(`${engine} ${info.provider}\n` + results.join("\n"));
if (errors.length) console.log("page errors:\n  " + errors.join("\n  "));
if (results.some((r) => r.startsWith("FAIL")) || errors.length) process.exitCode = 1;
