import { defineConfig, devices } from "@playwright/test";

const xwingBin = process.env.XWING_BIN ?? "../target/release/xwing";

const webServerOutput = process.env.XWING_E2E_QUIET === "1" ? "ignore" : "pipe";

export default defineConfig({
  testDir: "./e2e",
  outputDir: "./test-results",
  timeout: 30_000,
  expect: {
    timeout: 5_000,
    toHaveScreenshot: { animations: "disabled", caret: "hide", maxDiffPixelRatio: 0.01 },
  },
  fullyParallel: true,
  forbidOnly: true,
  // `reducedMotion` is a context option, not a top-level `use` key: spelled at
  // the top level it is ignored without a warning, and then every presence
  // animation runs — which stalls whenever the headless page stops painting
  // frames, leaving elements that should have gone.
  use: {
    baseURL: "http://127.0.0.1:8990",
    colorScheme: "dark",
    contextOptions: { reducedMotion: "reduce" },
    trace: "retain-on-failure",
  },
  webServer: [
    {
      command: `${xwingBin} serve --root e2e/fixtures --port 8990 --no-open --users-config e2e/users.yaml`,
      url: "http://127.0.0.1:8990/",
      reuseExistingServer: false,
      timeout: 20_000,
      stdout: webServerOutput,
      stderr: webServerOutput,
    },
    {
      // Read-only permissions and an oversized file, so the read-only and
      // truncated-preview paths get a real browser instead of a source check.
      command: `bun e2e/prepare-roots.mjs && ${xwingBin} serve --root .e2e-limited --port 8991 --no-open --users-config e2e/users-readonly.yaml`,
      url: "http://127.0.0.1:8991/",
      reuseExistingServer: false,
      timeout: 60_000,
      stdout: webServerOutput,
      stderr: webServerOutput,
    },
    {
      // The admin console. It only answers behind an authenticated user, so this
      // one runs with the trusted-proxy header mode and an admin user; the specs
      // that use it send the matching `X-Forwarded-User` header.
      command: `${xwingBin} serve --root e2e/fixtures --port 8993 --no-open --users-config e2e/users.yaml --require-auth --trusted-auth-proxy 127.0.0.1 --admin-user e2e-admin`,
      url: "http://127.0.0.1:8993/",
      reuseExistingServer: false,
      timeout: 60_000,
      stdout: webServerOutput,
      stderr: webServerOutput,
    },
    {
      // A writable root of its own for the rename tests. They create and remove
      // real files, and e2e/fixtures is shared with the tests that assert on
      // that listing's row order, selection counts and snapshots.
      command: `bun e2e/prepare-roots.mjs && ${xwingBin} serve --root .e2e-rename --port 8992 --no-open --users-config e2e/users-full.yaml`,
      url: "http://127.0.0.1:8992/",
      reuseExistingServer: false,
      timeout: 60_000,
      stdout: webServerOutput,
      stderr: webServerOutput,
    },
    {
      command: `bun e2e/prepare-upload-root.mjs && ${xwingBin} serve --root .e2e-upload --port 8994 --no-open --users-config e2e/users-full.yaml`,
      url: "http://127.0.0.1:8994/",
      reuseExistingServer: false,
      timeout: 60_000,
      stdout: webServerOutput,
      stderr: webServerOutput,
    },
    {
      command: "bun upload-lab/fault-proxy.mjs",
      url: "http://127.0.0.1:8995/__events",
      reuseExistingServer: false,
      timeout: 20_000,
      env: { FAULT_PORT: "8995", FAULT_UPSTREAM_PORT: "8994" },
      stdout: webServerOutput,
      stderr: webServerOutput,
    },
    {
      command: "bun upload-lab/fault-proxy.mjs",
      url: "http://127.0.0.1:8996/__events",
      reuseExistingServer: false,
      timeout: 20_000,
      env: { FAULT_PORT: "8996", FAULT_UPSTREAM_PORT: "8994" },
      stdout: webServerOutput,
      stderr: webServerOutput,
    },
  ],
  projects: [
    {
      name: "chromium",
      use: { ...devices["Desktop Chrome"] },
      testIgnore: /upload-fault\.spec\.ts/,
    },
    {
      name: "firefox",
      use: { ...devices["Desktop Firefox"] },
      testIgnore: /upload-fault\.spec\.ts/,
    },
    {
      name: "chromium-upload",
      use: { ...devices["Desktop Chrome"] },
      testMatch: /upload-fault\.spec\.ts/,
    },
    {
      name: "webkit-upload",
      use: { ...devices["Desktop Safari"] },
      testMatch: /upload-fault\.spec\.ts/,
    },
  ],
});
