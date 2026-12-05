// Optional browser smoke for a running xwing-rs instance.
//
// PLAYWRIGHT_PATH=/path/to/playwright/index.mjs \
//   BASE_URL=http://127.0.0.1:8991 SMOKE_USER=alice node scripts/ui-smoke.mjs
//
// The script expects a server with write permission for SMOKE_USER and an
// existing hello.txt for the editor check. It never edits that file.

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
