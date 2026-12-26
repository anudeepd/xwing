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
  await expect(page.getByRole("heading", { name: "Admin Console" })).toBeVisible();
  // `motion/react-m` components stay at their initial state without a
  // `LazyMotion` provider, which renders a mounted surface at opacity 0.
  await expect(page.locator(".xw-admin-shell")).toHaveCSS("opacity", "1");
  await expect(page.locator(".metric-card").first()).toBeVisible();
});

// The console's controls are `button` plus a set of utilities. That set is built
// from a template literal, and a brace mistake there turns every class into
// "[object Object]": the hooks still resolve, the DOM still passes, and the
// buttons quietly fall back to the user-agent grey.
test("console controls are styled, not just present", async ({ page }) => {
  await page.goto("/admin?tab=users");
  const save = page.getByRole("button", { name: "Save user" });
  await expect(save).toHaveCSS("background-color", "rgb(124, 58, 237)");
  await expect(save).toHaveCSS("border-radius", "8px");
  await expect(save).not.toHaveClass(/\[object/);

  const clear = page.getByRole("button", { name: "Clear" });
  await expect(clear).toHaveCSS("background-color", "rgb(24, 28, 40)");
});

test("every tab loads, announces one line and owns its URL", async ({ page }) => {
  await page.goto("/admin?tab=overview");
  await expect(page.locator("#admin-status")).toHaveText(/Overview loaded:/);

  await page.getByRole("tab", { name: "Users", exact: true }).click();
  await expect(page).toHaveURL(/\?tab=users$/);
  await expect(page.getByRole("tab", { name: "Users", exact: true })).toHaveAttribute(
    "aria-selected",
    "true",
  );
  await expect(page.locator("#admin-status")).toHaveText(/Users loaded:/);

  await page.getByRole("tab", { name: "Activity", exact: true }).click();
  await expect(page.locator("#admin-status")).toHaveText(/Activity loaded: \d+ events?\./);
  await expect(page.getByRole("table", { name: "Audit log" })).toBeVisible();

  await page.getByRole("tab", { name: "Trash", exact: true }).click();
  await expect(page.locator("#admin-status")).toHaveText(/Trash loaded: \d+ transactions?\./);

  await page.goBack();
  await expect(page).toHaveURL(/\?tab=activity$/);
  await expect(page.getByRole("tab", { name: "Activity", exact: true })).toHaveAttribute(
    "aria-selected",
    "true",
  );
});

test("the console opens from the file browser without a loading card", async ({ page }) => {
  await page.goto("/");
  await page.getByRole("link", { name: "Admin", exact: true }).click();

  await expect(page).toHaveURL(/\/admin$/);
  await expect(page.locator(".xw-admin-shell")).toBeVisible();
  // The handover marker keeps the cold-load card off the arriving console.
  expect(await page.locator(".boot-loading").count()).toBe(0);
});

test("the overview paints its skeleton while metrics are pending", async ({ page }) => {
  const { promise: pending, resolve: release } = Promise.withResolvers<void>();
  await page.route("**/api/admin/metrics", async (route) => {
    await pending;
    await route.continue();
  });
  await page.goto("/admin");
  const skeleton = page.locator('#admin-view [aria-busy="true"]');
  await expect(skeleton).toBeVisible();
  await expect(page.locator(".metric-card")).toHaveCount(0);
  release();
  await expect(page.locator(".metric-card").first()).toBeVisible();
  await expect(skeleton).toHaveCount(0);
});

test("the console hands back to the file browser", async ({ page }) => {
  await page.goto("/admin");
  await page.getByRole("link", { name: "Back to files", exact: true }).click();
  await expect(page).toHaveURL(/\/$/);
  await expect(page.getByRole("table", { name: "Files" })).toBeVisible();
});

test("the console hands back with reduced motion", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.goto("/admin");
  await page.getByRole("link", { name: "Back to files", exact: true }).click();
  await expect(page).toHaveURL(/\/$/);
});

test("a destructive confirmation opens on Cancel", async ({ page }) => {
  await page.goto("/admin?tab=activity");
  // A retention no event can fall outside, so the purge deletes nothing: this is
  // about which control the dialog hands focus to.
  await page.getByRole("button", { name: "Purge history" }).click();

  const dialog = page.getByRole("alertdialog", { name: "Purge audit history?" });
  await expect(dialog).toBeVisible();
  await expect(dialog.getByRole("button", { name: "Cancel" })).toBeFocused();
  await dialog.getByLabel("Older than (days)").fill("36500");

  await page.keyboard.press("Escape");
  await expect(dialog).toHaveCount(0);
  await expect(page.getByRole("button", { name: "Purge history" })).toBeFocused();
});

test("the user form explains a rejected name on the field", async ({ page }) => {
  await page.goto("/admin?tab=users");
  const username = page.locator("#username");
  await username.fill("alice/bob");
  await page.getByRole("button", { name: "Save user" }).click();

  const error = page.locator("#user-form-error");
  await expect(error).toBeVisible();
  await expect(error).toHaveText("A username cannot contain a slash.");
  await expect(username).toHaveAttribute("aria-invalid", "true");
  await expect(username).toHaveAttribute("aria-describedby", "user-form-error");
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
  // The select still reserves its chevron's room.
  await expect(page.getByRole("combobox", { name: "Show" })).toHaveCSS("padding-right", "34px");
});

// The console's scroll surface is its 100dvh main. Long activity content must
// scroll there while the shell stays pinned to the viewport.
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
  await page.route("**/api/admin/activity*", (route) =>
    route.fulfill({
      json: {
        events,
        summary: {
          event_count: events.length,
          active_users: 1,
          by_user: [{ username: "alice", event_count: events.length }],
        },
      },
    }),
  );
  await page.goto("/admin?tab=activity");
  await expect(page.getByRole("table", { name: "Audit log" })).toBeVisible();

  const scroll = await page.evaluate(() => {
    const shell = document.querySelector<HTMLElement>(".xw-admin-shell")!;
    const main = document.querySelector<HTMLElement>(".mantine-AppShell-main")!;
    main.scrollTo(0, 500);
    return {
      mainOverflow: main.scrollHeight - main.clientHeight,
      mainScrollTop: main.scrollTop,
      shellHeight: shell.getBoundingClientRect().height,
      viewportHeight: window.innerHeight,
    };
  });
  expect(scroll.mainOverflow).toBeGreaterThan(0);
  expect(scroll.mainScrollTop).toBeGreaterThan(0);
  expect(scroll.shellHeight).toBe(scroll.viewportHeight);
});

// The account identity and Sign out share the sidebar footer; the user name
// must stay on its side of the divider instead of crowding Sign out off the rail.
test("the sidebar account stays clear of Sign out", async ({ page }) => {
  await page.goto("/admin");
  const account = page.locator(".xw-nav-user");
  const signOut = page.getByRole("button", { name: "Sign out", exact: true });
  await expect(account).toContainText("e2e-admin");
  await expect(signOut).toBeVisible();
  const [accountBox, signOutBox] = await Promise.all([
    account.boundingBox(),
    signOut.boundingBox(),
  ]);
  expect(accountBox && signOutBox).toBeTruthy();
  expect(accountBox!.x + accountBox!.width).toBeLessThanOrEqual(signOutBox!.x);
});

// An error toast has no countdown to match a timer that is not running: it stays
// until it is replaced or dismissed, and says so with a button instead of a bar.
test("an error toast stays until it is dismissed", async ({ page }) => {
  await page.route(/\/api\/admin\/activity\?older_than_days=/, (route) =>
    route.fulfill({
      status: 500,
      contentType: "application/json",
      body: JSON.stringify({ detail: "Purge failed" }),
    }),
  );
  await page.goto("/admin?tab=activity");
  await page.getByRole("button", { name: "Purge history" }).click();
  await page.getByRole("alertdialog").getByRole("button", { name: "Purge history" }).click();

  const toast = page.getByRole("alert").filter({ hasText: "Purge failed" });
  await expect(toast).toBeVisible();
  await expect(toast.locator(".toast-timer")).toHaveCount(0);
  await toast.getByRole("button", { name: "Dismiss" }).click();
  await expect(toast).toHaveCount(0);
});

// The sign-out overlay's action is `hidden` until a session actually expires.
// A `display` utility on the button outranked the `hidden` attribute and showed an
// empty violet bar under "Signing out".
test("the sign-out overlay does not show its Sign in now button", async ({ page }) => {
  await page.route("**/_auth/logout", (route) => route.fulfill({ status: 204 }));
  await page.goto("/admin");
  await page.getByRole("button", { name: "Sign out" }).click();
  await expect(page.locator("#auth-overlay")).toBeVisible();
  await expect(page.locator("#auth-overlay-action")).toBeHidden();
});
