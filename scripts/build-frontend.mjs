// Build X-wing's frontend with Bun's native bundler.
//
// The Rust server owns the HTML, so the entries are the three React roots plus
// the stylesheet the Jinja templates link. Bun emits the fingerprinted files and
// chunks; this script adds the CodeMirror bundle, rewrites font URLs for
// /static/assets, and writes the manifest `asset()` in src/templates.rs reads.
//
// Run with: bun build-frontend.mjs [--watch]

import { watch } from "node:fs";
import { copyFileSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { basename, dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { createHash } from "node:crypto";

const scriptDir = dirname(fileURLToPath(import.meta.url));
const projectRoot = resolve(scriptDir, "..");
const frontendDir = resolve(projectRoot, "frontend");
const staticDir = resolve(projectRoot, "assets/static");
const outDir = resolve(staticDir, "assets");
const watchMode = process.argv.includes("--watch");

const hash8 = (data) => createHash("sha256").update(data).digest("hex").slice(0, 8);

async function buildOnce() {
  rmSync(outDir, { recursive: true, force: true });

  const result = await Bun.build({
    entrypoints: [
      resolve(frontendDir, "src/app.tsx"),
      resolve(frontendDir, "src/editor.tsx"),
      resolve(frontendDir, "src/admin.tsx"),
      resolve(frontendDir, "src/style.css"),
    ],
    outdir: outDir,
    target: "browser",
    splitting: true,
    minify: true,
    sourcemap: process.env.XWING_COVERAGE === "1" ? "linked" : "none",
    jsx: { runtime: "automatic" },
    naming: {
      entry: "[name]-[hash].[ext]",
      chunk: "chunk-[name]-[hash].[ext]",
      asset: "fonts/[name]-[hash].[ext]",
    },
    loader: { ".woff": "copy", ".woff2": "copy" },
  });

  if (!result.success) {
    for (const log of result.logs) console.error(log);
    throw new Error("Bun.build failed");
  }

  const entryFile = (stem) => {
    const artifact = result.outputs.find(
      (output) =>
        output.kind === "entry-point" &&
        output.path.endsWith(".js") &&
        basename(output.path).startsWith(`${stem}-`),
    );
    if (!artifact) throw new Error(`Build produced no entry for ${stem}`);
    return basename(artifact.path);
  };

  const cssArtifact = result.outputs.find(
    (output) => output.path.endsWith(".css") && basename(output.path).startsWith("style-"),
  );
  if (!cssArtifact) throw new Error("Build produced no stylesheet entry");

  // Fontsource faces are copied into outDir/fonts by the copy loaders. The Rust
  // server only serves /static/assets, so the CSS below rewrites these paths to
  // /static/assets/fonts.
  const outFontDir = resolve(outDir, "fonts");
  const fontMap = new Map();
  for (const name of readdirSync(outFontDir)) {
    if (!name.endsWith(".woff2") && !name.endsWith(".woff")) continue;
    fontMap.set(name, `/static/assets/fonts/${name}`);
  }

  // The editor bundle is built separately and committed under static/.
  const codemirrorBytes = readFileSync(resolve(staticDir, "codemirror-bundle.js"));
  const codemirrorHashed = `codemirror-bundle-${hash8(codemirrorBytes)}.js`;
  copyFileSync(resolve(staticDir, "codemirror-bundle.js"), resolve(outDir, codemirrorHashed));

  const manifest = {
    "app.js": entryFile("app"),
    "editor.js": entryFile("editor"),
    "admin.js": entryFile("admin"),
    "codemirror-bundle.js": codemirrorHashed,
  };

  // Fonts: expose a stable logical key per emitted face (subset stem without
  // Bun's content hash) so templates can preload the exact hashed URL each page
  // needs. The value keeps its `fonts/` directory: `asset()` only prefixes
  // `/static/assets/`.
  for (const [name, to] of fontMap) {
    if (!name.endsWith(".woff2")) continue;
    const stem = name.replace(/-[0-9a-z]{8}\.woff2$/i, "");
    manifest[`fonts/${stem}.woff2`] = to.replace("/static/assets/", "");
  }

  // Stylesheets: rewrite the font URLs, then name the file after its final
  // bytes, so a font change moves the stylesheet's cache key with it.
  const cssName = basename(cssArtifact.path);
  let text = readFileSync(cssArtifact.path, "utf8");
  text = text.replace(
    /url\(["']?(?:\.\/|\/)?(?:assets\/)?fonts\/([^"')]+)["']?\)/g,
    (match, file) => {
      const target = fontMap.get(file);
      return target ? `url(${target})` : match;
    },
  );
  const hashedCss = `style-${hash8(text)}.css`;
  writeFileSync(resolve(outDir, hashedCss), text);
  if (hashedCss !== cssName) rmSync(cssArtifact.path);
  manifest["style.css"] = hashedCss;

  for (const target of ["app.js", "editor.js", "admin.js", "style.css"]) {
    if (!manifest[target]) throw new Error(`Build produced no file for ${target}`);
  }

  const sorted = Object.fromEntries(
    Object.entries(manifest).sort(([a], [b]) => a.localeCompare(b)),
  );
  writeFileSync(resolve(outDir, "manifest.json"), `${JSON.stringify(sorted, null, 2)}\n`);
  console.log("manifest:", sorted);
}

if (watchMode) {
  await buildOnce();
  console.log("Watching frontend/src for changes...");
  let timer;
  watch(resolve(frontendDir, "src"), { recursive: true }, () => {
    clearTimeout(timer);
    timer = setTimeout(async () => {
      try {
        await buildOnce();
      } catch (error) {
        console.error(error instanceof Error ? error.message : error);
      }
    }, 100);
  });
} else {
  await buildOnce();
}
