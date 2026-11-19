import { launch, useTheme } from "./browser.mjs";
import http from "node:http";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const distDir = path.resolve(__dirname, "../dist");

const mockThreats = {
  events: [
    {
      id: 1,
      timestamp: new Date(Date.now() - 36 * 60 * 1000).toISOString(),
      client_ip: "34.176.161.19",
      site: "demo-dragonwatch.indoteksaft.co.id",
      category: "dotfiles",
      rule: "dotfiles (path)",
      place: "uri_path",
      method: "GET",
      uri: "/.env.sample",
      action: "block"
    },
    {
      id: 2,
      timestamp: new Date(Date.now() - 36 * 60 * 1000).toISOString(),
      client_ip: "34.176.161.19",
      site: "demo-dragonwatch.indoteksaft.co.id",
      category: "dotfiles",
      rule: "dotfiles (path)",
      place: "uri_path",
      method: "GET",
      uri: "/.env.old",
      action: "block"
    },
    {
      id: 3,
      timestamp: new Date(Date.now() - 36 * 60 * 1000).toISOString(),
      client_ip: "34.176.161.19",
      site: "demo-dragonwatch.indoteksaft.co.id",
      category: "dotfiles",
      rule: "dotfiles (path)",
      place: "uri_path",
      method: "GET",
      uri: "/.env.save",
      action: "block"
    },
    {
      id: 4,
      timestamp: new Date(Date.now() - 36 * 60 * 1000).toISOString(),
      client_ip: "34.176.161.19",
      site: "demo-dragonwatch.indoteksaft.co.id",
      category: "dotfiles",
      rule: "dotfiles (path)",
      place: "uri_path",
      method: "GET",
      uri: "/.env.backup",
      action: "block"
    }
  ],
  stats: {
    total_blocked: 99,
    total_logged: 0,
    categories: [{ category: "dotfiles", total: 99 }]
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
    return res.end(
      JSON.stringify({
        version: "0.1.0",
        hostname: "gateway-primary",
        uptime_seconds: 182400,
        config: { path: "/etc/conduit/conduit.yaml", revision: 12, pending_restart: [] },
        sites: [],
        crowdsec: {
          lapi_url: "http://127.0.0.1:8080",
          update_interval_seconds: 30,
          failures_in_a_row: 0,
          last_pull: new Date().toISOString()
        }
      })
    );
  }
  if (url.pathname === "/api/v1/auth/session") {
    res.setHeader("Content-Type", "application/json");
    return res.end(
      JSON.stringify({ authenticated: true, name: "admin", role: "admin", csrf_token: "test" })
    );
  }
  let filePath = path.join(distDir, url.pathname.replace(/^\/console/, ""));
  if (url.pathname === "/console" || url.pathname === "/console/") filePath = path.join(distDir, "index.html");
  if (!fs.existsSync(filePath) || fs.statSync(filePath).isDirectory()) filePath = path.join(distDir, "index.html");

  const ext = path.extname(filePath);
  const types = { ".html": "text/html", ".js": "text/javascript", ".css": "text/css", ".svg": "image/svg+xml" };
  res.setHeader("Content-Type", types[ext] ?? "application/octet-stream");
  fs.createReadStream(filePath).pipe(res);
});

server.listen(0, async () => {
  const port = server.address().port;
  const browser = await launch();
  const page = await browser.newPage();
  await page.setViewport({ width: 1684, height: 900 });
  await useTheme(page, "dark");
  await page.goto(`http://127.0.0.1:${port}/console/security`);

  // Switch to Threat Monitor
  const tabBtn = await page.waitForSelector("div.seg button:nth-child(2)");
  await tabBtn.click();
  await page.waitForSelector(".feed-tbl tbody tr", { timeout: 3000 });

  const metrics = await page.evaluate(() => {
    const ths = Array.from(document.querySelectorAll(".feed-tbl th")).map((th) => ({
      text: th.innerText,
      width: Math.round(th.getBoundingClientRect().width)
    }));
    const tbl = document.querySelector(".feed-tbl");
    const wrap = document.querySelector(".feed-table-wrap");
    const rightBox = document.querySelector(".threats-cols > .stack");
    const numEl = document.querySelector(".threat-bars .num");
    const meterEl = document.querySelector(".threat-bars .meter");
    const numRect = numEl?.getBoundingClientRect();
    const meterRect = meterEl?.getBoundingClientRect();
    const overlap = numRect && meterRect ? !(meterRect.right <= numRect.left || numRect.right <= meterRect.left) : false;

    return {
      tblWidth: Math.round(tbl.getBoundingClientRect().width),
      rightBoxWidth: Math.round(rightBox.getBoundingClientRect().width),
      wrapScrollWidth: wrap.scrollWidth,
      wrapClientWidth: wrap.clientWidth,
      ths,
      meterNumOverlap: overlap
    };
  });
  console.log("VIEWPORT 1684 METRICS:", JSON.stringify(metrics, null, 2));

  const artifactPath =
    "/home/tesseract/.gemini/antigravity-cli/brain/dae42f10-2ff6-4d70-8ff4-50742cef1265/threat-feed-and-sidebar-balanced.png";
  const layoutCols = await page.waitForSelector('.threats-cols');
  await layoutCols.screenshot({ path: artifactPath });
  console.log("Screenshot saved to", artifactPath);

  await browser.close();
  server.close();
});
