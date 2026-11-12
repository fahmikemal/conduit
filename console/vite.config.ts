import { defineConfig, type Plugin } from "vite";
import { svelte } from "@sveltejs/vite-plugin-svelte";

// CodeMirror's styles go through style-mod, which writes them into a <style> element unless
// the editor lives in a shadow root. The console's CSP has no 'unsafe-inline', so that
// element is refused; a constructed style sheet (CSSOM, which CSP does not govern) is used
// for the document too wherever the browser has them (Chrome 73, Firefox 101, Safari 16.4).
// The build stops if style-mod no longer has the line this changes.
function styleModAdopted(): Plugin {
  const from = "if (!root.head && root.adoptedStyleSheets && win.CSSStyleSheet) {";
  return {
    name: "style-mod-adopted",
    transform(code, id) {
      if (!/[\\/]style-mod[\\/]/.test(id)) return null;
      if (!code.includes(from)) this.error(`style-mod changed: "${from}" is gone, so its CSP patch no longer applies`);
      return { code: code.replace(from, "if (root.adoptedStyleSheets && win.CSSStyleSheet) {"), map: null };
    },
  };
}

// Served by conduit's admin listener under /console/. `bun run dev` proxies the API to a
// running conduit (CONDUIT_ADMIN, default http://127.0.0.1:9180).
const admin = process.env.CONDUIT_ADMIN ?? "http://127.0.0.1:9180";

export default defineConfig({
  base: "/console/",
  plugins: [svelte(), styleModAdopted()],
  build: {
    outDir: "dist",
    assetsDir: "assets",
    sourcemap: false,
    target: "es2022",
    modulePreload: { polyfill: false },
    assetsInlineLimit: 0,
    reportCompressedSize: true,
  },
  server: {
    proxy: { "/api": admin },
  },
});
