// Optional browser smoke for a running xwing-rs instance.
//
// PLAYWRIGHT_PATH=/path/to/playwright/index.mjs \
//   BASE_URL=http://127.0.0.1:8991 SMOKE_USER=alice node scripts/ui-smoke.mjs
//
// The script expects an existing hello.txt for the editor check and an admin
// user. Set SMOKE_UPLOAD=1 when SMOKE_USER has write permission to also upload
// a small file through the browser file input.

import fs from "node:fs";
import os from "node:os";
import path from "node:path";

const base = process.env.BASE_URL || "http://127.0.0.1:8991";
const user = process.env.SMOKE_USER || "alice";
const playwrightPath = process.env.PLAYWRIGHT_PATH || "playwright";
const { chromium } = await import(playwrightPath);

const errors = [];
const results = [];
const browser = await chromium.launch({ headless: true });
try {
  const context = await browser.newContext({
    extraHTTPHeaders: { "X-Forwarded-User": user },
  });
  const page = await context.newPage();
  page.on("pageerror", (error) => errors.push(`pageerror: ${error.message}`));
  page.on("console", (message) => {
    if (message.type() === "error") errors.push(`console: ${message.text()}`);
  });

  await page.goto(`${base}/`, { waitUntil: "networkidle" });
  await page.waitForSelector("text=Upload files", { timeout: 5000 });
  results.push("listing rendered");

  await page.goto(`${base}/hello.txt?edit`, { waitUntil: "networkidle" });
  await page.waitForSelector(".cm-content", { timeout: 5000 });
  results.push("editor rendered");

  if (process.env.SMOKE_UPLOAD === "1") {
    const name = `ui-smoke-${Date.now()}.txt`;
    const upload = path.join(os.tmpdir(), name);
    const content = "uploaded by the browser smoke test\n";
    fs.writeFileSync(upload, content);
    try {
      await page.goto(`${base}/`, { waitUntil: "networkidle" });
      await page.locator("input[type=file]").first().setInputFiles(upload);
      await page.waitForSelector(`text=${name}`, { timeout: 30_000 });
      let downloaded = "";
      for (let attempt = 0; attempt < 120; attempt += 1) {
        const response = await fetch(`${base}/${name}`, {
          headers: { "X-Forwarded-User": user },
        });
        downloaded = await response.text();
        if (downloaded === content) break;
        await new Promise((resolve) => setTimeout(resolve, 250));
      }
      if (downloaded !== content) throw new Error("uploaded bytes differ");
      results.push(`file input upload rendered and matches: ${name}`);
    } finally {
      fs.rmSync(upload, { force: true });
    }
  }

  await page.goto(`${base}/admin`, { waitUntil: "networkidle" });
  await page.waitForSelector("text=Workspace administration", { timeout: 5000 });
  results.push("admin rendered");

  await context.close();
} finally {
  await browser.close();
}

if (errors.length) {
  console.error(JSON.stringify({ results, errors }, null, 2));
  process.exit(1);
}
console.log(JSON.stringify({ results, errors }, null, 2));
