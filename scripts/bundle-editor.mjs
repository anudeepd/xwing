// Build a self-contained CodeMirror 6 bundle for X-wing's in-browser editor.
// Uses Bun's native bundler; run with: bun bundle-editor.mjs
// Output: ../assets/static/codemirror-bundle.js

import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const scriptDir = dirname(fileURLToPath(import.meta.url));
const outputDir = resolve(scriptDir, "../assets/static");
const entrypoint = resolve(scriptDir, "codemirror-entry.mjs");

const result = await Bun.build({
  entrypoints: [entrypoint],
  outdir: outputDir,
  naming: { entry: "codemirror-bundle.js" },
  target: "browser",
  format: "iife",
  minify: true,
});

if (!result.success) {
  for (const log of result.logs) console.error(log);
  process.exit(1);
}

console.log("Done -> assets/static/codemirror-bundle.js");
