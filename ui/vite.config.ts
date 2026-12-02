import { readdirSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { gzipSync } from "node:zlib";
import { svelte } from "@sveltejs/vite-plugin-svelte";
import tailwindcss from "@tailwindcss/vite";
import { defineConfig, type Plugin } from "vite";

function gzipAssets(): Plugin {
  const walk = (dir: string, out: string[]) => {
    for (const name of readdirSync(dir)) {
      const full = join(dir, name);
      const st = statSync(full);
      if (st.isDirectory()) {
        walk(full, out);
      } else if (st.isFile() && /\.(html|js|mjs|css|svg|json)$/.test(name)) {
        out.push(full);
      }
    }
  };
  return {
    name: "gzip-assets",
    apply: "build",
    closeBundle() {
      const files: string[] = [];
      walk(join(import.meta.dirname, "dist"), files);
      for (const file of files) {
        const raw = readFileSync(file);
        if (raw.length < 512) continue;
        const gz = gzipSync(raw, { level: 9 });
        if (gz.length < raw.length) {
          writeFileSync(`${file}.gz`, gz);
        }
      }
    },
  };
}

export default defineConfig({
  base: "/admin/",
  plugins: [tailwindcss(), svelte(), gzipAssets()],
  build: {
    outDir: "dist",
    emptyOutDir: true,
    assetsInlineLimit: 0,
    sourcemap: false,
  },
  server: {
    proxy: {
      "/admin/api": "http://127.0.0.1:8787",
    },
  },
});
