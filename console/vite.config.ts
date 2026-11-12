import { defineConfig } from "vite";
import { svelte } from "@sveltejs/vite-plugin-svelte";

// Served by conduit's admin listener under /console/. `bun run dev` proxies the API to a
// running conduit (CONDUIT_ADMIN, default http://127.0.0.1:9180).
const admin = process.env.CONDUIT_ADMIN ?? "http://127.0.0.1:9180";

export default defineConfig({
  base: "/console/",
  plugins: [svelte()],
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
