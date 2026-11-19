import { launch, useTheme } from "./browser.mjs";
import http from "node:http";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const distDir = path.resolve(__dirname, "../dist");
const shotsDir = path.resolve(__dirname, "shots");
fs.mkdirSync(shotsDir, { recursive: true });

const mockThreats = {
  events: [
    {
      id: 1,
      timestamp: new Date(Date.now() - 41 * 60 * 1000).toISOString(),
      client_ip: "146.70.51.58",
      site: "indoteksaft.co.id",
      category: "dotfiles",
      rule: "dotfiles (path)",
      place: "uri_path",
      method: "GET",
      uri: "/.env.old",
      action: "block"
    },
    {
      id: 2,
      timestamp: new Date(Date.now() - 15 * 60 * 1000).toISOString(),
      client_ip: "185.220.101.5",
      site: "kemal.id",
      category: "sqli",
      rule: "union-select (query)",
      place: "query",
      method: "GET",
      uri: "/api/users?id=1%20UNION%20SELECT%20password%20FROM%20users",
      action: "block"
    },
    {
      id: 3,
      timestamp: new Date(Date.now() - 5 * 60 * 1000).toISOString(),
      client_ip: "194.26.29.112",
      site: "indoteksaft.co.id",
      category: "traversal",
      rule: "path-traversal (uri)",
      place: "uri_path",
      method: "GET",
      uri: "/static/../../etc/passwd",
      action: "block"
    },
    {
      id: 4,
      timestamp: new Date(Date.now() - 2 * 60 * 1000).toISOString(),
      client_ip: "45.154.255.89",
      site: "kemal.id",
      category: "scanners",
      rule: "nuclei-scanner (user_agent)",
      place: "user_agent",
      method: "GET",
      uri: "/",
      action: "block"
    }
  ],
  stats: {
    total_blocked: 1420,
    total_logged: 12,
    categories: [
      { category: "dotfiles", total: 650 },
      { category: "sqli", total: 380 },
      { category: "traversal", total: 240 },
      { category: "scanners", total: 110 },
      { category: "php", total: 40 }
    ]
  }
};

const server = http.createServer((req, res) => {
  const url = new URL(req.url, "http://127.0.0.1");

  if (url.pathname === "/api/v1/security/threats") {
    res.setHeader("Content-Type", "application/json");
    return res.end(JSON.stringify(mockThreats));
  }
  if (url.pathname === "/api/v1/status") {
    res.setHeader("Content-Type", "application/json");
    return res.end(JSON.stringify({
      version: "0.1.0",
      hostname: "gateway-primary",
      uptime_seconds: 182400,
      config: { path: "/etc/conduit/conduit.yaml", revision: 12, pending_restart: [] },
      sites: [
        { id: "indoteksaft.co.id", hosts: ["indoteksaft.co.id"], upstream: "indoteksaft-pool", plugins: ["block_exploits", "crowdsec"] },
        { id: "kemal.id", hosts: ["kemal.id"], upstream: "kemal-pool", plugins: ["block_exploits"] }
      ],
      crowdsec: {
        lapi_url: "http://127.0.0.1:8080",
        update_interval_seconds: 30,
        failures_in_a_row: 0,
        last_pull: new Date().toISOString()
      }
    }));
  }
  if (url.pathname === "/api/v1/summary") {
    res.setHeader("Content-Type", "application/json");
    return res.end(JSON.stringify({
      requests: 540,
      in_flight: 4,
      covered_seconds: 60,
      blocked: [{ by: "crowdsec", count: 202 }]
    }));
  }
  if (url.pathname === "/api/v1/config") {
    res.setHeader("Content-Type", "application/json");
    return res.end(JSON.stringify({ path: "/etc/conduit/conduit.yaml", revision: 12, pending_restart: [] }));
  }
  if (url.pathname === "/api/v1/security/decisions") {
    res.setHeader("Content-Type", "application/json");
    return res.end(JSON.stringify({
      decisions: [{ id: 1, origin: "crowdsec", type: "ban", scope: "ip", value: "198.51.100.99", duration: "3h59m", scenario: "http-crawl" }]
    }));
  }
  if (url.pathname === "/api/v1/security/whitelist") {
    res.setHeader("Content-Type", "application/json");
    return res.end(JSON.stringify({ whitelist: { ips: ["10.122.95.1", "127.0.0.1"], cidrs: ["10.0.0.0/8"] } }));
  }
  if (url.pathname === "/api/v1/auth/session") {
    res.setHeader("Content-Type", "application/json");
    return res.end(JSON.stringify({
      authenticated: true,
      name: "admin",
      role: "admin",
      csrf_token: "mock-csrf-token"
    }));
  }

  // Serve static assets from console/dist
  let filePath = path.join(distDir, url.pathname.replace(/^\/console\//, ""));
  if (url.pathname === "/console" || url.pathname === "/console/" || !fs.existsSync(filePath) || fs.statSync(filePath).isDirectory()) {
    filePath = path.join(distDir, "index.html");
  }

  if (fs.existsSync(filePath)) {
    const ext = path.extname(filePath);
    const mimeMap = {
      ".html": "text/html",
      ".js": "application/javascript",
      ".css": "text/css",
      ".woff2": "font/woff2",
      ".svg": "image/svg+xml"
    };
    res.setHeader("Content-Type", mimeMap[ext] || "application/octet-stream");
    return res.end(fs.readFileSync(filePath));
  }

  res.statusCode = 404;
  res.end("Not found");
});

await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
const port = server.address().port;
const base = `http://127.0.0.1:${port}`;
console.log(`Test server running at ${base}`);

const browser = await launch();

try {
  for (const theme of ["light", "dark"]) {
    const ctx = await browser.createBrowserContext();
    const page = await ctx.newPage();
    page.on("console", (m) => console.log("PAGE LOG:", m.text()));
    page.on("pageerror", (err) => console.log("PAGE ERR:", err));
    await page.setViewport({ width: 1440, height: 900 });
    await useTheme(page, theme);

    // Mock localStorage session
    await page.evaluateOnNewDocument(() => {
      localStorage.setItem("conduit.session", JSON.stringify({ user: "admin", role: "admin" }));
    });

    await page.goto(`${base}/console/security`, { waitUntil: "networkidle0" });
    await new Promise((r) => setTimeout(r, 600));

    console.log("Current URL:", page.url());
    const bodyText = await page.evaluate(() => document.body.innerText.slice(0, 300));
    console.log("Body preview:", bodyText.replace(/\n+/g, " "));

    // Switch to Threat Monitor sub-tab
    const tabs = await page.$$("[role=tab]");
    for (const tab of tabs) {
      const text = await page.evaluate((el) => el.textContent, tab);
      if (text && text.includes("Threat Monitor")) {
        await tab.click();
        break;
      }
    }

    await page.waitForSelector(".feed-toolbar", { timeout: 5000 });
    await new Promise((r) => setTimeout(r, 500));

    const metrics = await page.evaluate(() => {
      const cols = document.querySelector(".threats-cols");
      const box = document.querySelector(".box[aria-labelledby='h-threats']");
      const tbl = document.querySelector(".feed-tbl");
      const wrap = document.querySelector(".feed-table-wrap");
      const ths = Array.from(document.querySelectorAll(".feed-tbl th")).map((th) => ({
        text: th.textContent.trim(),
        width: th.getBoundingClientRect().width,
      }));
      return {
        colsGrid: cols ? window.getComputedStyle(cols).gridTemplateColumns : null,
        boxWidth: box?.getBoundingClientRect().width,
        tblWidth: tbl?.getBoundingClientRect().width,
        tblScrollWidth: tbl?.scrollWidth,
        wrapScrollWidth: wrap?.scrollWidth,
        wrapClientWidth: wrap?.clientWidth,
        ths,
      };
    });
    console.log("LAYOUT METRICS:", JSON.stringify(metrics, null, 2));

    // Capture standard view
    const defaultShot = path.join(shotsDir, `threat-dropdown-${theme}-closed.png`);
    await page.screenshot({ path: defaultShot, fullPage: false });
    console.log(`Saved screenshot: ${defaultShot}`);

    // Click the custom select dropdown trigger
    const selectTrigger = await page.$(".sel-btn");
    if (selectTrigger) {
      await selectTrigger.click();
      await page.waitForSelector(".sel-menu", { timeout: 3000 });
      await new Promise((r) => setTimeout(r, 300));

      // Capture open dropdown view
      const openShot = path.join(shotsDir, `threat-dropdown-${theme}-open.png`);
      await page.screenshot({ path: openShot, fullPage: false });
      console.log(`Saved screenshot: ${openShot}`);

      // Click option "SQL Injection"
      const options = await page.$$(".sel-item");
      for (const opt of options) {
        const text = await page.evaluate((el) => el.textContent, opt);
        if (text && text.includes("SQL Injection")) {
          await opt.click();
          break;
        }
      }
      await new Promise((r) => setTimeout(r, 400));

      const filteredShot = path.join(shotsDir, `threat-dropdown-${theme}-filtered.png`);
      await page.screenshot({ path: filteredShot, fullPage: false });
      console.log(`Saved screenshot: ${filteredShot}`);
    }

    await ctx.close();
  }
} finally {
  await browser.close();
  server.close();
}
