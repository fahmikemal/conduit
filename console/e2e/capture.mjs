// Visits every console screen and reports errors, CSP violations, overflow and axe results.
// usage: node capture.mjs BASE OUTDIR [screens,comma] [widths,comma] [themes,comma]
import { engine, launch, useTheme } from "./browser.mjs";
import fs from "node:fs";
import path from "node:path";

const [base, out, only, widthsArg, themesArg] = process.argv.slice(2);
fs.mkdirSync(out, { recursive: true });
const axeSrc = fs.readFileSync(new URL("../node_modules/axe-core/axe.min.js", import.meta.url), "utf8");
const screens = (only ?? "sign-in,overview,sites,upstreams,certificates,security,security-limits,security-bots,cache,configuration,editor,form,form-plugins,audit,access,account").split(",");
const paths = {
  "sign-in": "/console/", overview: "/console/", sites: "/console/sites", upstreams: "/console/upstreams",
  certificates: "/console/certificates", security: "/console/security", cache: "/console/cache",
  configuration: "/console/configuration", editor: "/console/configuration/edit", form: "/console/configuration/form?section=site&id=app", audit: "/console/audit",
  access: "/console/access", account: "/console/account",
  "security-limits": "/console/security", "security-bots": "/console/security",
  "form-plugins": "/console/configuration/form?section=site&id=api&open=Plugins&add=bots",
};
// Screens that are a tab of another: the tab's name, clicked once the screen is shown.
const tabs = { "security-limits": "Rate Limiting", "security-bots": "Bot & Policy" };
const widths = (widthsArg ?? "2560,1920,1440,1024,375").split(",").map(Number);
const themes = (themesArg ?? "light,dark").split(",");
const user = process.env.CONSOLE_USER ?? "root";
const pass = process.env.CONSOLE_PASS ?? "admin password 1";

const browser = await launch();
const report = [];
for (const theme of themes) {
  const ctx = await browser.createBrowserContext();
  const page = await ctx.newPage();
  const errors = [];
  page.on("console", (m) => m.type() === "error" && errors.push(m.text()));
  page.on("pageerror", (e) => errors.push(String(e)));
  await useTheme(page, theme);
  await page.evaluateOnNewDocument(() => {
    window.__csp = [];
    document.addEventListener("securitypolicyviolation", (e) => window.__csp.push(`${e.violatedDirective} ${e.blockedURI}`));
  });
  let signedIn = false;
  for (const name of screens) {
    for (const w of widths) {
      await page.setViewport({ width: w, height: w < 600 ? 812 : 900 });
      if (name === "sign-in") {
        if (signedIn) continue;
        await page.goto(base + paths[name], { waitUntil: "networkidle0" });
      } else {
        if (!signedIn) {
          await page.goto(base + "/console/", { waitUntil: "networkidle0" });
          if (await page.$("#si-user")) {
            await page.type("#si-user", user);
            await page.type("#si-pass", pass);
            await Promise.all([page.waitForSelector(".shell", { timeout: 15000 }), page.click("button[type=submit]")]);
          }
          signedIn = true;
        }
        await page.goto(base + paths[name], { waitUntil: "networkidle0" });
        await page.waitForSelector("main h1", { timeout: 10000 });
        if (tabs[name]) {
          await page.evaluate((t) => [...document.querySelectorAll("[role=tab]")].find((b) => b.textContent.trim() === t)?.click(), tabs[name]);
          await new Promise((r) => setTimeout(r, 800));
        }
      }
      await new Promise((r) => setTimeout(r, 400));
      const overflow = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
      await page.evaluate(axeSrc);
      const axe = await page.evaluate(async () => {
        const r = await window.axe.run(document, { runOnly: { type: "tag", values: ["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"] } });
        return r.violations.map((v) => `${v.id} (${v.nodes.length}): ${v.nodes.slice(0, 2).map((n) => n.target.join(" ")).join(" | ")}`);
      });
      const csp = await page.evaluate(() => window.__csp.splice(0));
      const file = path.join(out, `${engine === "chrome" ? "" : engine + "-"}${name}-${theme}-${w}.png`);
      await page.screenshot({ path: file, fullPage: true });
      report.push({ name, theme, w, overflow, axe, csp, errors: errors.splice(0) });
    }
  }
  await ctx.close();
}
await browser.close();
console.log(engine);
for (const r of report) {
  const bad = r.overflow > 0 || r.axe.length || r.csp.length || r.errors.length;
  if (bad) process.exitCode = 1;
  console.log(`${bad ? "!!" : "ok"} ${r.name} ${r.theme} ${r.w}` + (r.overflow > 0 ? ` overflow=${r.overflow}` : "") + (r.csp.length ? ` csp=${r.csp.join(";")}` : "") + (r.errors.length ? ` errors=${r.errors.join(" ;; ").slice(0, 300)}` : "") + (r.axe.length ? `\n     axe: ${r.axe.join("\n     axe: ")}` : ""));
}
