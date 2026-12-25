import { readdirSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { gzipSync } from "node:zlib";
import tailwindcss from "@tailwindcss/vite";
import react from "@vitejs/plugin-react";
import { defineConfig, type Plugin } from "vite";

function gzipAssets(): Plugin {
  const walk = (dir: string): string[] =>
    readdirSync(dir).flatMap((name) => {
      const full = join(dir, name);
      if (statSync(full).isDirectory()) return walk(full);
      return /\.(html|js|css|svg|json)$/.test(name) ? [full] : [];
    });
  return {
    name: "gzip-assets",
    apply: "build",
    closeBundle() {
      for (const file of walk(join(import.meta.dirname, "dist"))) {
        const raw = readFileSync(file);
        if (raw.length < 512) continue;
        const gz = gzipSync(raw, { level: 9 });
        if (gz.length < raw.length) writeFileSync(`${file}.gz`, gz);
      }
    },
  };
}

export default defineConfig({
  base: "/admin/",
  plugins: [react(), tailwindcss(), gzipAssets()],
  resolve: {
    alias: { "@": join(import.meta.dirname, "src") },
  },
  build: {
    outDir: "dist",
    emptyOutDir: true,
    assetsInlineLimit: 0,
    sourcemap: false,
  },
  server: {
    proxy: { "/admin/api": process.env.OPENGATEWAY_URL ?? "http://127.0.0.1:8787" },
  },
});
