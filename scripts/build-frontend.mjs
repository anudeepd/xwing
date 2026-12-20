// Build X-wing's frontend: Vite (React + Mantine PostCSS chain)
// produces the entries, then this script fingerprints them the way the Rust
// `asset()` helper expects.
//
// The Rust server owns the HTML, so Vite runs without an index.html: the entries
// are the three React roots plus the stylesheet the Jinja templates link. The
// emitted JS keeps Vite's own hashed names, because its chunk graph references
// them; only the CSS is renamed here, after the bundled font URLs inside it have
// been rewritten.
//
// Run with: node build-frontend.mjs

import { execFileSync } from "child_process";
import { fileURLToPath } from "url";
import { dirname, resolve } from "path";
import { rmSync, readdirSync, readFileSync, writeFileSync, copyFileSync, existsSync } from "fs";
import { createHash } from "crypto";

const scriptDir = dirname(fileURLToPath(import.meta.url));
const projectRoot = resolve(scriptDir, "..");
const frontendDir = resolve(projectRoot, "frontend");
const staticDir = resolve(projectRoot, "assets/static");
const outDir = resolve(staticDir, "assets");

const hash8 = (data) => createHash("sha256").update(data).digest("hex").slice(0, 8);

rmSync(outDir, { recursive: true, force: true });

// Vite empties the output directory itself; keeping the rm above means a failed
// build cannot leave yesterday's hashed entries behind next to new ones.
execFileSync(process.execPath, [resolve(projectRoot, "frontend/node_modules/vite/bin/vite.js"), "build", "--config", resolve(frontendDir, "vite.config.ts")], {
  cwd: frontendDir,
  stdio: "inherit",
});

// Vite emits the fontsource faces it finds in the stylesheet into outDir/fonts.
// The Rust server only serves /static/assets, so the built CSS below rewrites
// Vite's bare /assets/fonts URLs; the files themselves are already where the
// server expects them.
const outFontDir = resolve(outDir, "fonts");
const fontMap = new Map();
for (const name of readdirSync(outFontDir)) {
  if (!name.endsWith(".woff2") && !name.endsWith(".woff")) continue;
  fontMap.set(name, `/static/assets/fonts/${name}`);
}

// The editor bundle is prebuilt and committed under static/, not produced above.
const codemirrorBytes = readFileSync(resolve(staticDir, "codemirror-bundle.js"));
const codemirrorHashed = `codemirror-bundle-${hash8(codemirrorBytes)}.js`;
copyFileSync(resolve(staticDir, "codemirror-bundle.js"), resolve(outDir, codemirrorHashed));

/** Vite's own manifest names the emitted file for each input. */
const viteManifest = JSON.parse(readFileSync(resolve(outDir, ".vite/manifest.json"), "utf8"));
const entryFile = (source) => {
  const record = viteManifest[source];
  if (!record?.file) throw new Error(`Vite manifest has no entry for ${source}`);
  return record.file;
};

// Logical name to emitted file, which is what `asset()` in src/templates.rs resolves.
const manifest = {
  "app.js": entryFile("src/app.tsx"),
  "editor.js": entryFile("src/editor.tsx"),
  "admin.js": entryFile("src/admin.tsx"),
  "codemirror-bundle.js": codemirrorHashed,
};

// Fonts: expose a stable logical key per emitted face (subset stem without
// Vite's content hash) so templates can preload the exact hashed URL each page
// needs instead of guessing. The value keeps its `fonts/` directory: `asset()`
// only prefixes `/static/assets/`, so a bare file name would resolve one
// directory too high and every preload would 404.
for (const [name, to] of fontMap) {
  if (!name.endsWith(".woff2")) continue;
  const stem = name.replace(/-[0-9a-f]{8}\.woff2$/, "");
  manifest[`fonts/${stem}.woff2`] = to.replace("/static/assets/", "");
}

// Stylesheets: rewrite the font URLs, then name each file after its final
// bytes, so a font change moves the stylesheet's cache key with it.
const CSS_ENTRIES = [
  { input: "style", key: "style.css", stem: "style" },
];
for (const name of readdirSync(outDir)) {
  if (!name.endsWith(".css")) continue;
  const logical = CSS_ENTRIES.find(entry => name.startsWith(`${entry.input}-`));
  if (!logical) continue;
  const { key, stem } = logical;
  let text = readFileSync(resolve(outDir, name), "utf8");
  // Vite resolves an assetFileNames subdirectory to a root-relative URL
  // (`/fonts/x.woff2`); older layouts used `/assets/...`. Match both in one
  // pass so a rewritten target cannot be rewritten again.
  text = text.replace(/url\((?:\/assets)?\/fonts\/([^)]+)\)/g, (match, file) => {
    const target = fontMap.get(file);
    return target ? `url(${target})` : match;
  });
  const hashed = `${stem}-${hash8(text)}.css`;
  writeFileSync(resolve(outDir, hashed), text);
  if (hashed !== name) rmSync(resolve(outDir, name));
  manifest[key] = hashed;
}

for (const target of ["app.js", "editor.js", "admin.js", "style.css"]) {
  if (!manifest[target]) throw new Error(`Build produced no file for ${target}`);
}

// Vite's manifest is an input to this script, not something the app serves.
rmSync(resolve(outDir, ".vite"), { recursive: true, force: true });
if (existsSync(resolve(outDir, "manifest.json"))) rmSync(resolve(outDir, "manifest.json"));

const sorted = Object.fromEntries(Object.entries(manifest).sort(([a], [b]) => a.localeCompare(b)));
writeFileSync(resolve(outDir, "manifest.json"), `${JSON.stringify(sorted, null, 2)}\n`);

console.log("manifest:", sorted);
