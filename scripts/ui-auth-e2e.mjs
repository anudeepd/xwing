// End-to-end browser check for embedded LDAP login, admin allowlist sync,
// logout, and the resulting login policy.
//
// PLAYWRIGHT_PATH=/path/to/playwright/index.mjs bun scripts/ui-auth-e2e.mjs

import fs from "node:fs";
import net from "node:net";
import path from "node:path";
import { spawn } from "node:child_process";

const root = path.resolve(import.meta.dirname, "..");
const playwrightPath = process.env.PLAYWRIGHT_PATH || "playwright";
const { chromium } = await import(playwrightPath);
const work = path.join(root, "target", "e2e-auth");
fs.rmSync(work, { recursive: true, force: true });
fs.mkdirSync(work, { recursive: true });

const freePort = () =>
  new Promise((resolve, reject) => {
    const server = net.createServer();
    server.listen(0, "127.0.0.1", () => {
      const port = server.address().port;
      server.close(() => resolve(port));
    });
    server.on("error", reject);
  });

const ldapPort = await freePort();
const httpPort = await freePort();
const base = `http://127.0.0.1:${httpPort}`;
const fixtureYaml = path.join(work, "directory.yaml");
const ldapYaml = path.join(work, "ldap.yaml");
const usersYaml = path.join(work, "users.yaml");
const servedRoot = path.join(work, "root");
fs.mkdirSync(servedRoot);
fs.writeFileSync(path.join(servedRoot, "hello.txt"), "hello from the browser E2E\n");
fs.writeFileSync(usersYaml, 'users:\n  "*": rwd\n  alice: rwd\n');
fs.writeFileSync(
  ldapYaml,
  `ldap:
  url: ldap://127.0.0.1:${ldapPort}
  bind_dn: "cn=svc-xwing,dc=example,dc=com"
  bind_password: "service-password"
  base_dn: "dc=example,dc=com"
  user_filter: "(uid={username})"
  group_dn: "cn=xwing-users,dc=example,dc=com"
  allowed_users: [alice]
  block_plaintext_ldap: false
  require_authorization_rule: true
proxy:
  secret_key: fixture-only-9876543210-zyxwvutsrqponmlk
  secure_cookies: false
  manage_ldap_allowlist: true
`,
);
fs.writeFileSync(
  fixtureYaml,
  `directory:
  base_dn: "dc=example,dc=com"
entries:
  - dn: "dc=example,dc=com"
    objectClass: ["top", "domain"]
    dc: "example"
  - dn: "cn=svc-xwing,dc=example,dc=com"
    objectClass: ["top", "person", "inetOrgPerson"]
    cn: "svc-xwing"
    sn: "Service"
    userPassword: "service-password"
  - dn: "ou=users,dc=example,dc=com"
    objectClass: ["top", "organizationalUnit"]
    ou: "users"
  - dn: "uid=alice,ou=users,dc=example,dc=com"
    objectClass: ["top", "person", "inetOrgPerson"]
    uid: "alice"
    cn: "Alice"
    sn: "Alice"
    userPassword: "alice-secret"
  - dn: "uid=bob,ou=users,dc=example,dc=com"
    objectClass: ["top", "person", "inetOrgPerson"]
    uid: "bob"
    cn: "Bob"
    sn: "Bob"
    userPassword: "bob-secret"
  - dn: "cn=xwing-users,dc=example,dc=com"
    objectClass: ["top", "groupOfNames"]
    cn: "xwing-users"
    member:
      - "uid=alice,ou=users,dc=example,dc=com"
      - "uid=bob,ou=users,dc=example,dc=com"
`,
);

const children = [];
const start = (command, args, env = {}) => {
  const child = spawn(command, args, {
    cwd: root,
    env: { ...process.env, ...env },
    stdio: ["ignore", "pipe", "pipe"],
  });
  children.push(child);
  return child;
};
const stop = () => {
  for (const child of children) {
    try {
      child.kill("SIGTERM");
    } catch {
      // The process is already gone; stop the rest.
    }
  }
};
process.on("exit", stop);
process.on("SIGINT", () => process.exit(130));
process.on("SIGTERM", () => process.exit(143));

const waitFor = async (child, text, timeout = 30_000) => {
  let output = "";
  const deadline = Date.now() + timeout;
  child.stdout.on("data", (chunk) => {
    output += chunk;
  });
  child.stderr.on("data", (chunk) => {
    output += chunk;
  });
  while (Date.now() < deadline) {
    if (output.includes(text)) return output;
    if (child.exitCode !== null) throw new Error(`process exited early:\n${output}`);
    await new Promise((resolve) => setTimeout(resolve, 50));
  }
  throw new Error(`timed out waiting for ${text}:\n${output}`);
};

const ldap = start(path.join(root, "target/debug/examples/ldap_fixture"), [], {
  LDAP_YAML: fixtureYaml,
  LDAP_PORT: String(ldapPort),
});
await waitFor(ldap, "LDAP_READY");
const xwing = start(path.join(root, "target/debug/xwing"), [
  "serve",
  "--root",
  servedRoot,
  "--users-config",
  usersYaml,
  "--ldap-config",
  ldapYaml,
  "--admin-user",
  "alice",
  "--host",
  "127.0.0.1",
  "--port",
  String(httpPort),
  "--no-open",
]);
await waitFor(xwing, "X-wing listening");
for (let attempt = 0; attempt < 100; attempt += 1) {
  try {
    const response = await fetch(`${base}/_xwing/healthz`);
    if (response.ok) break;
  } catch {
    // Not listening yet; retry until the deadline.
  }
  await new Promise((resolve) => setTimeout(resolve, 50));
}

const browser = await chromium.launch({ headless: true });
const errors = [];
const results = [];
const newPage = async () => {
  const context = await browser.newContext();
  const page = await context.newPage();
  page.on("pageerror", (error) => errors.push(`pageerror: ${error.message}`));
  page.on("console", (message) => {
    if (message.type() === "error") errors.push(`console: ${message.text()}`);
  });
  return { context, page };
};
const login = async (page, username, password) => {
  await page.goto(`${base}/`, { waitUntil: "networkidle" });
  await page.waitForURL(/\/_auth\/login/);
  await page.fill("#username", username);
  await page.fill("#password", password);
  await page.getByRole("button", { name: "Sign in" }).click();
};
try {
  const alice = await newPage();
  await login(alice.page, "alice", "wrong");
  await alice.page.getByRole("alert").waitFor();
  results.push("wrong password shows an alert");

  await alice.page.fill("#password", "alice-secret");
  await alice.page.getByRole("button", { name: "Sign in" }).click();
  await alice.page.waitForURL(`${base}/`);
  await alice.page.getByRole("button", { name: "Upload", exact: true }).waitFor();
  results.push("alice logged in and the listing rendered");

  await alice.page.goto(`${base}/admin`, { waitUntil: "networkidle" });
  await alice.page.getByRole("heading", { name: "Admin Console" }).waitFor();
  await alice.page.getByRole("tab", { name: "Users" }).click();

  const bobDenied = await newPage();
  await login(bobDenied.page, "bob", "bob-secret");
  await bobDenied.page.getByRole("alert").waitFor();
  results.push("bob was denied before the allowlist change");
  await bobDenied.context.close();

  await alice.page.getByLabel("Username").fill("bob");
  await alice.page.getByRole("button", { name: "Save user" }).click();
  await alice.page.getByText("Saved bob. Access updated live.").waitFor();
  results.push("admin saved bob");
  if (!fs.readFileSync(ldapYaml, "utf8").includes("bob")) {
    throw new Error("ldap.allowed_users did not receive bob");
  }
  results.push("bob reached ldap.allowed_users");

  const bobAllowed = await newPage();
  await login(bobAllowed.page, "bob", "bob-secret");
  await bobAllowed.page.waitForURL(`${base}/`);
  await bobAllowed.page.getByRole("button", { name: "Upload", exact: true }).waitFor();
  results.push("bob logged in after the allowlist change");
  await bobAllowed.context.close();

  await alice.page.goto(`${base}/admin?tab=users`, { waitUntil: "networkidle" });
  const row = alice.page.getByRole("row").filter({ hasText: "bob" });
  await row.getByRole("button", { name: "Remove" }).click();
  const dialog = alice.page.getByRole("alertdialog", { name: /Remove bob\?/ });
  await dialog.getByRole("button", { name: "Remove user" }).click();
  await alice.page.getByText("Deleted bob. Access updated live.").waitFor();
  if (fs.readFileSync(ldapYaml, "utf8").includes("bob")) {
    throw new Error("ldap.allowed_users still contains bob after delete");
  }
  results.push("admin deleted bob and the allowlist removed bob");

  const bobAfter = await newPage();
  await login(bobAfter.page, "bob", "bob-secret");
  await bobAfter.page.getByRole("alert").waitFor();
  results.push("bob was denied after the delete");
  await bobAfter.context.close();

  await alice.page.getByRole("button", { name: "Sign out" }).click();
  await alice.page.waitForURL(/\/_auth\/login/);
  results.push("logout returned to the login page");
  await alice.context.close();
} finally {
  await browser.close();
}

console.log(JSON.stringify({ results, errors }, null, 2));
stop();
await new Promise((resolve) => setTimeout(resolve, 200));
process.exit(errors.length ? 1 : 0);
