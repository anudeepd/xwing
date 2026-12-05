// Browser check for the embedded login template.
//
// PLAYWRIGHT_PATH=/path/to/playwright/index.mjs node scripts/ui-login-smoke.mjs
//
// The script renders assets/templates/login.html with Jinja, then checks the
// real CSS and script in Chromium. It does not need a running server.

import { execFileSync } from "node:child_process";

const playwrightPath = process.env.PLAYWRIGHT_PATH || "playwright";
const { chromium } = await import(playwrightPath);

const render = (error) =>
  execFileSync(
    "uv",
    [
      "run",
      "python",
      "-c",
      [
        "from jinja2 import Environment, FileSystemLoader",
        "env = Environment(loader=FileSystemLoader('assets/templates'), autoescape=True)",
        `print(env.get_template('login.html').render(csrf_nonce='n', csrf_token='t', login_path='/_auth/login', redirect='/', error=${error === null ? 'None' : JSON.stringify(error)}))`,
      ].join("\n"),
    ],
    { cwd: ".", encoding: "utf8" },
  );

const browser = await chromium.launch({ headless: true });
const results = [];
try {
  const page = await browser.newPage();
  await page.setContent(render(null));
  await page.fill("#password", "hunter2");
  const toggle = page.getByRole("button", { name: "Show password" });
  await toggle.click();
  if ((await page.locator("#password").getAttribute("type")) !== "text") {
    throw new Error("password reveal did not switch to text");
  }
  await page.getByRole("button", { name: "Hide password" }).click();
  if ((await page.locator("#password").getAttribute("type")) !== "password") {
    throw new Error("password hide did not switch to password");
  }
  results.push("password reveal");

  const errorPage = await browser.newPage();
  await errorPage.setContent(render("Invalid username or password."));
  await errorPage.waitForTimeout(50);
  const focused = await errorPage.evaluate(() => document.activeElement?.id);
  if (focused !== "login-error") {
    throw new Error(`error is not focused: ${focused}`);
  }
  results.push("error focus");
  if (!(await errorPage.locator(".error").isVisible())) {
    throw new Error("error message is not visible");
  }
  results.push("error visible");
  await errorPage.close();
} finally {
  await browser.close();
}
console.log(JSON.stringify({ results }, null, 2));
