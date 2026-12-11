import { expect, test } from "./coverage-fixture";

/**
 * The admin console only answers behind LDAPGate, so these specs run against the
 * trusted-proxy server on 8993 and identify themselves the way a proxy would.
 * Everything here is read-only against the shared fixtures: the purge uses a
 * retention no event can fall outside, and the form check is refused client side
 * before a request is made.
 */
test.use({
  baseURL: "http://127.0.0.1:8993",
  extraHTTPHeaders: { "X-Forwarded-User": "e2e-admin" },
});

test("the console mounts and is painted, not merely present", async ({ page }) => {
  await page.goto("/admin");
  await expect(page.getByRole("heading", { name: "Workspace administration" })).toBeVisible();
  // `motion/react-m` components stay at their initial state without a
  // `LazyMotion` provider, which renders a mounted surface at opacity 0.
  await expect(page.locator(".admin-shell")).toHaveCSS("opacity", "1");
  await expect(page.locator(".metric-card").first()).toBeVisible();
});

// The console's controls are `button` plus a set of utilities. That set is built
// from a template literal, and a brace mistake there turns every class into
// "[object Object]": the hooks still resolve, the DOM still passes, and the
// buttons quietly fall back to the user-agent grey.
test("console controls are styled, not just present", async ({ page }) => {
  await page.goto("/admin?tab=users");
  const save = page.getByRole("button", { name: "Save user" });
  // Dark scheme (the suite emulates it): Mantine's filled xwing token
  // resolves to the lighter #8b5cf6 face and the default radius is 8px.
  await expect(save).toHaveCSS("background-color", "rgb(139, 92, 246)");
  await expect(save).toHaveCSS("border-radius", "8px");
  await expect(save).not.toHaveClass(/\[object/);

  const clear = page.getByRole("button", { name: "Clear" });
  await expect(clear).toHaveCSS("background-color", "rgb(19, 26, 42)");
});

test("every tab loads, announces one line and owns its URL", async ({ page }) => {
  await page.goto("/admin?tab=overview");
  await expect(page.locator("#admin-status")).toHaveText(/Overview loaded:/);

  await page.getByRole("link", { name: "Users" }).click();
  await expect(page).toHaveURL(/\?tab=users$/);
  await expect(page.locator(".admin-tab.active")).toHaveAttribute("aria-current", "page");
  await expect(page.locator("#admin-status")).toHaveText(/Users loaded:/);

  await page.getByRole("link", { name: "Activity" }).click();
  await expect(page.locator("#admin-status")).toHaveText(/Activity loaded: \d+ events?\./);
  await expect(page.locator(".activity-table")).toBeVisible();

  await page.getByRole("link", { name: "Trash" }).click();
  await expect(page.locator("#admin-status")).toHaveText(/Trash loaded: \d+ transactions?\./);

  await page.goBack();
  await expect(page).toHaveURL(/\?tab=activity$/);
  await expect(page.locator(".admin-tab.active")).toHaveText("Activity");
});

test("the console opens from the file browser without a loading card", async ({ page }) => {
  await page.goto("/");
  await page.locator(".account-trigger").click();
  await page.getByRole("link", { name: "Admin panel" }).click();

  await expect(page).toHaveURL(/\/admin$/);
  await expect(page.locator(".admin-shell")).toBeVisible();
  // The handover marker keeps the cold-load card off the arriving console.
  expect(await page.locator(".boot-loading").count()).toBe(0);
});

test("the overview paints its skeleton while metrics are pending", async ({ page }) => {
  await page.route("**/api/admin/metrics", async route => {
    const response = await route.fetch();
    await new Promise(resolve => setTimeout(resolve, 300));
    await route.fulfill({ response });
  });
  await page.goto("/admin");
  await expect(page.locator(".loading-card")).toBeVisible();
  await expect(page.locator(".metric-card").first()).toBeVisible();
});

test("the console hands back to the file browser", async ({ page }) => {
  await page.goto("/admin");
  await page.locator(".brand").click();
  await expect(page).toHaveURL(/\/$/);
  await expect(page.getByRole("table", { name: "Files" })).toBeVisible();
});

test("the console hands back with reduced motion", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.goto("/admin");
  await page.locator(".brand").click();
  await expect(page).toHaveURL(/\/$/);
});

test("a destructive confirmation opens on Cancel", async ({ page }) => {
  await page.goto("/admin?tab=activity");
  // A retention no event can fall outside, so the purge deletes nothing: this is
  // about which control the dialog hands focus to.
  // The retention field is labelled "Older than" inside the "Purge audit
  // history" section, so the destructive action is not the field's label.
  await page.getByLabel("Older than").fill("36500");
  await page.getByRole("button", { name: "Purge history" }).click();

  const dialog = page.getByRole("dialog", { name: "Purge audit history?" });
  await expect(dialog).toBeVisible();
  await expect(dialog.getByRole("button", { name: "Cancel" })).toBeFocused();

  await page.keyboard.press("Escape");
  await expect(dialog).toHaveCount(0);
  await expect(page.getByRole("button", { name: "Purge history" })).toBeFocused();
});

test("the user form explains a rejected name on the field", async ({ page }) => {
  await page.goto("/admin?tab=users");
  const username = page.getByLabel("Username", { exact: true });
  await username.fill("alice/bob");
  await page.getByRole("button", { name: "Save user" }).click();

  const error = page.locator("#user-form-error");
  await expect(error).toBeVisible();
  await expect(error).toHaveText("A username cannot contain a slash.");
  await expect(username).toHaveAttribute("aria-invalid", "true");
  await expect(username).toHaveAttribute("aria-describedby", "user-form-help user-form-error");
  await expect(username).toBeFocused();
});

// The activity filter padded its fields on the right for a select's chevron, which
// the date field does not have: the calendar button sat 32px in from the edge with
// a dead gap after it.
test("the date filter keeps its calendar button at the edge of the field", async ({ page }) => {
  await page.goto("/admin?tab=activity");
  const since = page.getByLabel("Since");
  await expect(since).toHaveCSS("padding-right", "12px");
  await expect(since).toHaveCSS("padding-left", "12px");
  // The select still reserves its chevron's room (Mantine's default size).
  await expect(page.getByLabel("Show")).toHaveCSS("padding-right", "34px");
});

// The console's only scroll surface is `.admin-shell`. The visually hidden
// status line at the end of its content is absolutely positioned; while the
// shell was static, that line's containing block was the viewport, so long
// content made the document scroll too. The user got a second scrollbar, and
// scrolling it walked the 100dvh shell up off screen, leaving black below it.
test("long activity content scrolls the console, not the document", async ({ page }) => {
  const events = Array.from({ length: 200 }, (_, index) => ({
    occurred_at: new Date(Date.UTC(2026, 7, 1, 12, 0, 0) - index * 60_000).toISOString(),
    username: "alice",
    method: "move",
    path: `/fixtures/file-${index}.txt`,
    details: null,
    status_code: 200,
    duration_ms: 1,
  }));
  await page.route("**/api/admin/activity*", route => route.fulfill({
    json: {
      events,
      summary: { event_count: events.length, active_users: 1, by_user: [{ username: "alice", event_count: events.length }] },
    },
  }));
  await page.goto("/admin?tab=activity");
  await expect(page.locator(".activity-action")).toHaveCount(events.length);

  const scroll = await page.evaluate(() => {
    const shell = document.querySelector<HTMLElement>(".admin-shell")!;
    const documentScroller = document.scrollingElement!;
    window.scrollTo(0, 500);
    return {
      documentOverflow: documentScroller.scrollHeight - documentScroller.clientHeight,
      windowScrollY: window.scrollY,
      shellOverflow: shell.scrollHeight - shell.clientHeight,
    };
  });
  expect(scroll.documentOverflow).toBe(0);
  expect(scroll.windowScrollY).toBe(0);
  expect(scroll.shellOverflow).toBeGreaterThan(0);
});

// The account wrapper was not positioned, so its menu was pinned to the viewport
// edge and sat on top of the Sign out button instead of under its own trigger.
test("the account menu opens under its trigger and clear of Sign out", async ({ page }) => {
  await page.goto("/admin");
  await page.locator(".account-trigger").click();
  const [trigger, menu, signOut] = await Promise.all([
    page.locator(".account-trigger").boundingBox(),
    page.locator("#account-menu").boundingBox(),
    page.getByRole("button", { name: "Sign out" }).boundingBox(),
  ]);
  expect(trigger && menu && signOut).toBeTruthy();
  expect(Math.round(menu!.x + menu!.width)).toBe(Math.round(trigger!.x + trigger!.width));
  expect(menu!.y).toBeGreaterThanOrEqual(trigger!.y + trigger!.height);
  expect(menu!.x + menu!.width).toBeLessThanOrEqual(signOut!.x);
});

// An error toast has no countdown to match a timer that is not running: it stays
// until it is replaced or dismissed, and says so with a button instead of a bar.
test("an error toast stays until it is dismissed", async ({ page }) => {
  await page.route(/\/api\/admin\/activity\?older_than_days=/, route =>
    route.fulfill({ status: 500, contentType: "application/json", body: JSON.stringify({ detail: "Purge failed" }) }));
  await page.goto("/admin?tab=activity");
  await page.getByRole("button", { name: "Purge history" }).click();
  await page.getByRole("dialog").getByRole("button", { name: "Purge history" }).click();

  const toast = page.getByRole("alert").filter({ hasText: "Purge failed" });
  await expect(toast).toBeVisible();
  await expect(toast.locator(".toast-timer")).toHaveCount(0);
  await toast.getByRole("button", { name: "Dismiss" }).click();
  await expect(toast).toHaveCount(0);
});

// Theme switching must survive the admin shell too, and opening a dialog
// must never cost a CSP violation: Mantine's scroll lock used to inject a
// nonce-less <style> that `style-src 'self'` refused on every dialog.
test("theme switching works without CSP console errors", async ({ page }) => {
  const errors: string[] = [];
  page.on("console", message => {
    if (message.type() === "error") errors.push(message.text());
  });
  await page.goto("/admin?tab=activity");
  const html = page.locator("html");
  // Auto follows the suite's emulated dark OS preference.
  await expect(html).toHaveAttribute("data-mantine-color-scheme", "dark");

  await page.getByRole("button", { name: "Color theme" }).click();
  await page.getByRole("menuitem", { name: "Light" }).click();
  await expect(html).toHaveAttribute("data-mantine-color-scheme", "light");
  await expect
    .poll(() => page.evaluate(() => localStorage.getItem("mantine-color-scheme-value")))
    .toBe("light");

  await page.reload();
  await expect(html).toHaveAttribute("data-mantine-color-scheme", "light");

  await page.getByRole("button", { name: "Color theme" }).click();
  await page.getByRole("menuitem", { name: "Dark" }).click();
  await expect(html).toHaveAttribute("data-mantine-color-scheme", "dark");

  // A dialog open/close cycle (the scroll-lock path) stays CSP-clean and
  // injects no <style> element into the document.
  await page.getByLabel("Older than").fill("36500");
  await page.getByRole("button", { name: "Purge history" }).click();
  const dialog = page.getByRole("dialog", { name: "Purge audit history?" });
  await expect(dialog).toBeVisible();
  await expect.poll(() => page.evaluate(() => document.querySelectorAll("style").length)).toBe(0);
  await page.keyboard.press("Escape");
  await expect(dialog).toHaveCount(0);

  expect(errors.filter(text => text.includes("Content Security Policy"))).toEqual([]);
  expect(errors).toEqual([]);
});

// The sign-out overlay's action is `hidden` until a session actually expires.
// A `display` utility on the button outranked the `hidden` attribute and showed an
// empty violet bar under "Signing out".
test("the sign-out overlay does not show its Sign in now button", async ({ page }) => {
  await page.route("**/_auth/logout", route => route.fulfill({ status: 204 }));
  await page.goto("/admin");
  await page.getByRole("button", { name: "Sign out" }).click();
  await expect(page.locator("#auth-overlay")).toBeVisible();
  await expect(page.locator("#auth-overlay-action")).toBeHidden();
});
