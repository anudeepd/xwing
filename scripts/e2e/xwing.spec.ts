import { expect, test } from "./coverage-fixture";
import type { Locator, Page } from "@playwright/test";

/**
 * The writable root for the tests that create or delete real files — a server of
 * its own (see e2e/prepare-roots.mjs). `e2e/fixtures` is shared with the tests
 * that assert on its row order, selection counts and snapshots, and the chromium
 * and firefox projects run all of them at the same time, so a file appearing in
 * that listing mid-run breaks those assertions.
 */
const WRITABLE = "http://127.0.0.1:8992";

interface BootstrapFile {
  name: string;
  path: string;
  kind: "file" | "directory";
  size: number | null;
  modified: string | null;
  editable: boolean;
}

interface BootstrapPatch {
  permissions?: { read: boolean; write: boolean; delete: boolean };
  files?: BootstrapFile[];
}

/**
 * Serve the app with a patched bootstrap.
 *
 * The bootstrap is the embedded JSON the shell hydrates from, so patching it as
 * the document loads is how a state no fixture server provides gets exercised:
 * the three reachable `write`/`delete` combinations, and a listing that does not
 * change while a test is measuring it.
 */
async function gotoWithBootstrap(page: Page, patch: BootstrapPatch): Promise<void> {
  await page.route("**/*", async (route) => {
    const request = route.request();
    const accept = request.headers()["accept"] ?? "";
    const isHtml = request.method() === "GET" && accept.includes("text/html");
    const isDirectory =
      request.method() === "GET" && accept.includes("application/vnd.xwing.directory+json");
    if (!isHtml && !isDirectory) {
      await route.continue();
      return;
    }
    const response = await route.fetch();
    const headers = { ...response.headers() };
    delete headers["content-length"];
    delete headers["content-encoding"];
    const text = await response.text();
    if (isDirectory) {
      await route.fulfill({
        status: response.status(),
        headers,
        body: JSON.stringify({ ...JSON.parse(text), ...patch }),
      });
      return;
    }
    const patched = text.replace(
      /(<script type="application\/json" id="xwing-bootstrap">)([\s\S]*?)(<\/script>)/,
      (_match, open: string, json: string, close: string) =>
        `${open}${JSON.stringify({ ...JSON.parse(json), ...patch })}${close}`,
    );
    await route.fulfill({ status: response.status(), headers, body: patched });
  });
  await page.goto("/");
}

async function openTransfers(page: Page): Promise<Locator> {
  const toggle = page.getByRole("button", { name: "Toggle navigation" });
  if (await toggle.isVisible()) {
    await toggle.click();
    const nav = page.getByRole("dialog", { name: "Files navigation" });
    await expect(nav).toBeVisible();
    await nav.locator('a[data-nav="transfers"]').click();
  } else {
    await page.locator('a[data-nav="transfers"]:visible').click();
  }
  const drawer = page.getByRole("dialog", { name: "Transfers" });
  await expect(drawer).toBeVisible();
  return drawer;
}

async function closeTransfers(page: Page): Promise<void> {
  const drawer = page.getByRole("dialog", { name: "Transfers" });
  await drawer.getByRole("button", { name: "Close transfers" }).click();
  await expect(drawer).not.toBeVisible();
}

async function chooseParallel(page: Page, value: number): Promise<void> {
  const drawer = await openTransfers(page);
  const parallel = drawer.getByRole("radiogroup", { name: "Parallel uploads" });
  await parallel.getByText(String(value), { exact: true }).click();
  await expect(parallel.locator(`input[type="radio"][value="${value}"]`)).toBeChecked();
  await closeTransfers(page);
}

function fileRow(page: Page, name: string) {
  return page.getByRole("row").filter({
    has: page.getByRole("checkbox", { name: `Select ${name}`, exact: true }),
  });
}

function fileInput(page: Page) {
  return page.locator('input[type="file"][hidden]:not([webkitdirectory])');
}

test("daily browser workflow is keyboard-accessible", async ({ page }) => {
  await page.goto("/");
  await expect(page.getByRole("img", { name: "X-wing logo" })).toBeVisible();
  await expect(page.getByText("X-wing", { exact: true })).toBeVisible();
  await expect(page.getByLabel("Breadcrumb").getByText("Root", { exact: true })).toBeVisible();

  const transfers = await openTransfers(page);
  const parallel = transfers.getByRole("radiogroup", { name: "Parallel uploads" });
  await expect(parallel).toBeVisible();
  await parallel.getByText("8", { exact: true }).click();
  await expect(parallel.locator('input[type="radio"][value="8"]')).toBeChecked();
  await closeTransfers(page);

  const readme = fileRow(page, "README.md");
  const selection = page.getByRole("region", { name: "Selection actions" });
  const readmeCheckbox = page.getByRole("checkbox", { name: "Select README.md" });
  await readmeCheckbox.click();
  await expect(selection).toContainText("1 selected");
  await expect(readmeCheckbox).toBeFocused();
  await readme.focus();
  const releases = fileRow(page, "releases");
  await releases.click({ modifiers: ["Shift"] });
  await expect(selection).toContainText("2 selected");
  await expect.poll(() => page.evaluate(() => window.getSelection()?.toString() ?? "")).toBe("");
  await releases.click();
  await expect(selection).toContainText("1 selected");
  await releases.press("ArrowDown");
  await expect(fileRow(page, "README.md")).toBeFocused();
  await page.keyboard.press("Space");
  await expect(selection).toContainText("2 selected");
  await page.keyboard.press("Delete");
  const deleteDialog = page.getByRole("alertdialog", { name: "Move 2 items to trash?" });
  await expect(deleteDialog).toContainText("Move 2 items to trash?");
  await page.getByRole("button", { name: "Cancel" }).click();
  await releases.focus();
  await releases.press("Escape");
  await expect(selection).not.toBeVisible();
  await releases.focus();
  await releases.press("Enter");
  await expect(page).toHaveURL(/\/releases\/$/);
  await expect
    .poll(() =>
      fileRow(page, "checksums.txt").evaluate((element) => document.activeElement === element),
    )
    .toBe(true);
  await page.goBack();
  await expect(fileRow(page, "README.md")).toBeVisible();
});

test("file keyboard commands respect focus ownership", async ({ page }) => {
  await page.goto("/");

  const releases = fileRow(page, "releases");
  const releaseCheckbox = page.getByRole("checkbox", { name: "Select releases" });
  const releaseActions = page.getByRole("button", { name: "Actions for releases" });

  await releases.focus();
  await page.keyboard.press("Tab");
  await expect(releaseCheckbox).toBeFocused();
  await page.keyboard.press("Space");
  await expect(releaseCheckbox).toBeChecked();
  await expect(releaseCheckbox).toBeFocused();

  await page.keyboard.press("Escape");
  await expect(releaseCheckbox).not.toBeChecked();

  // Row actions live behind the row's overflow trigger and its Mantine menu.
  await releaseActions.focus();
  await page.keyboard.press("Enter");
  const menu = page.getByRole("menu");
  await expect(menu).toBeVisible();
  await expect
    .poll(() => page.evaluate(() => document.activeElement?.closest('[role="menu"]') !== null))
    .toBe(true);
  const moveToTrash = menu.getByRole("menuitem", { name: "Move to trash", exact: true });
  await moveToTrash.focus();
  await page.keyboard.press("Enter");
  const dialog = page.getByRole("alertdialog", { name: "Move 1 item to trash?" });
  await expect(dialog).toBeVisible();
  await expect(page.getByRole("menu")).toHaveCount(0);
  await expect(dialog.getByRole("button", { name: "Cancel" })).toBeFocused();
  await page.keyboard.press("Tab");
  await expect(dialog.getByRole("button", { name: "Move to trash" })).toBeFocused();
  await page.keyboard.press("Shift+Tab");
  await expect(dialog.getByRole("button", { name: "Cancel" })).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(dialog).not.toBeVisible();
  await expect(releaseActions).toBeFocused();
  await expect(page).toHaveURL(/\/$/);
});

test("row shortcuts and global selection escape work from natural focus", async ({ page }) => {
  await page.goto("/");

  const releases = fileRow(page, "releases");
  const selection = page.getByRole("region", { name: "Selection actions" });
  await releases.focus();
  await page.keyboard.press("Space");
  await expect(selection).toContainText("1 selected");

  await page.getByRole("button", { name: "New folder" }).focus();
  await page.keyboard.press("Escape");
  await expect(selection).toHaveCount(0);

  await releases.focus();
  await page.keyboard.press("Delete");
  const dialog = page.getByRole("alertdialog", { name: "Move 1 item to trash?" });
  await expect(dialog).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(releases).toBeFocused();

  await page.keyboard.press("Enter");
  await expect(page).toHaveURL(/\/releases\/$/);
});

test("Delete works again after dismissing a mouse-opened delete dialog", async ({ page }) => {
  await page.goto("/");

  const releaseCheckbox = page.getByRole("checkbox", { name: "Select releases" });
  await releaseCheckbox.click();
  await expect(releaseCheckbox).toBeChecked();

  const releaseActions = page.getByRole("button", { name: "Actions for releases" });
  await releaseActions.click();
  await page
    .getByRole("menu")
    .getByRole("menuitem", { name: "Move to trash", exact: true })
    .click();
  const dialog = page.getByRole("alertdialog", { name: "Move 1 item to trash?" });
  await page.keyboard.press("Escape");
  await expect(dialog).not.toBeVisible();
  await expect(releaseCheckbox).toBeChecked();

  await page.keyboard.press("Delete");
  await expect(dialog).toBeVisible();
  await page.keyboard.press("Escape");

  const bulkDelete = page
    .getByRole("region", { name: "Selection actions" })
    .getByRole("button", { name: "Delete", exact: true });
  await bulkDelete.click();
  await page.keyboard.press("Escape");
  await expect(bulkDelete).toBeFocused();
  await expect(releaseCheckbox).toBeChecked();

  await page.keyboard.press("Delete");
  await expect(dialog).toBeVisible();
});

test("selection controls preserve a useful keyboard focus", async ({ page }) => {
  await page.goto("/");

  const releases = fileRow(page, "releases");
  const selection = page.getByRole("region", { name: "Selection actions" });
  await releases.focus();
  await page.keyboard.press("Space");
  await expect(selection).toContainText("1 selected");
  await page.keyboard.press("Escape");
  await expect(selection).toHaveCount(0);
  await expect(releases).toBeFocused();

  await releases.click();
  await page.getByRole("button", { name: "Clear selection" }).click();
  await expect(selection).toHaveCount(0);
  await expect(releases).not.toHaveAttribute("aria-selected", "true");
});

test("mouse and keyboard transitions keep layer and trigger ownership", async ({ page }) => {
  await page.goto("/");

  const newFolder = page.getByRole("button", { name: "New folder" });
  await newFolder.click();
  const folderDialog = page.getByRole("dialog", { name: "New folder" });
  await expect(folderDialog.getByRole("textbox", { name: "Folder name" })).toBeFocused();
  await page.keyboard.press("Escape");
  // The exit is AnimatePresence's now, so assert what the user can observe: the
  // dialog leaves and the trigger takes focus back.
  await expect(folderDialog).not.toBeVisible();
  await expect(newFolder).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(folderDialog).toBeVisible();
  await page.keyboard.press("Escape");

  const transfers = page.getByRole("link", { name: "Transfers", exact: true });
  await transfers.click();
  const transfersDrawer = page.getByRole("dialog", { name: "Transfers" });
  await expect(transfersDrawer).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(transfersDrawer).not.toBeVisible();
  await expect(transfers).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(transfersDrawer).toBeVisible();
  await page.keyboard.press("Escape");

  const anonymous = page.getByText("anonymous", { exact: true });
  await expect(anonymous).toHaveCSS("font-size", "13px");
  await fileRow(page, "releases").click();
  await expect(anonymous).toBeVisible();
  await expect(page.getByRole("button", { name: "Account: anonymous" })).toHaveCount(0);
  await expect(page.getByRole("menu")).toHaveCount(0);
  const selection = page.getByRole("region", { name: "Selection actions" });
  await expect(selection).toContainText("1 selected");
  await page.keyboard.press("Escape");
  await expect(selection).not.toBeVisible();
});

test("dragging files exposes feedback and a delayed-drop fallback", async ({ page }) => {
  await page.clock.install();
  await page.goto("/");

  const app = page.locator(".xw-browser-root");
  await app.dispatchEvent("dragenter");
  await app.dispatchEvent("dragover");
  // Scoped: the boot card keeps role=status until its removal timer runs, and
  // this test freezes the clock, so a bare role lookup matches two elements.
  const target = page.locator(".xw-drop-target");
  await expect(target).toContainText("Drop files anywhere to upload");
  await expect(target).toContainText("Upload to /");

  await page.clock.fastForward(1000);
  await app.dispatchEvent("dragover");
  await page.clock.fastForward(1000);
  await expect(target).toContainText("Drop files anywhere to upload");

  await page.clock.fastForward(500);
  await expect(page.locator(".xw-drop-wait [role=status]")).toHaveText("Preparing upload…");

  await page.clock.fastForward(15000);
  await expect(page.locator(".xw-drop-wait [role=status]")).toHaveText(
    "Upload hasn't started yet.",
  );
  await expect(page.getByRole("button", { name: "Choose files" })).toBeVisible();
});

// The dismissal lives on its own: this one runs on the real clock, because the
// bar leaves through an exit animation and a fake clock's frozen frame loop
// never lets it finish.
test("dismissing the drop feedback clears it", async ({ page }) => {
  await page.goto("/");

  const app = page.locator(".xw-browser-root");
  await app.dispatchEvent("dragenter");
  await app.dispatchEvent("dragover");
  const waiting = page.locator(".xw-drop-wait");
  await expect(waiting).toBeVisible({ timeout: 4000 });

  await page.getByRole("button", { name: "Dismiss upload status" }).click();
  await expect(waiting).toHaveCount(0);
  await expect(page.locator(".xw-drop-target")).toHaveCount(0);
});

test("a completed browser upload refreshes the folder automatically", async ({ page }) => {
  await page.goto("/");

  const bootstrap = JSON.parse((await page.locator("#xwing-bootstrap").textContent()) ?? "{}") as {
    files: unknown[];
  } & Record<string, unknown>;
  let directoryRefreshes = 0;
  await page.route("**/*", async (route) => {
    const path = new URL(route.request().url()).pathname;
    if (path.startsWith("/_upload/")) {
      if (path === "/_upload/init") {
        return route.fulfill({
          status: 200,
          contentType: "application/json",
          body: JSON.stringify({
            upload_id: "browser-upload",
            chunk_size: 8 * 1024 * 1024,
            concurrency: 4,
            size: 18,
          }),
        });
      }
      if (path.endsWith("/complete")) {
        return route.fulfill({
          status: 200,
          contentType: "application/json",
          body: JSON.stringify({ path: "browser-upload.txt", size: 18 }),
        });
      }
      return route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({ received: 18, ranges: [[0, 18]], next_offset: 18 }),
      });
    }
    const accept = route.request().headers().accept ?? "";
    if (
      route.request().method() !== "GET" ||
      !accept.includes("application/vnd.xwing.directory+json")
    ) {
      return route.continue();
    }
    directoryRefreshes += 1;
    await new Promise((resolve) => setTimeout(resolve, 120));
    return route.fulfill({
      status: 200,
      contentType: "application/vnd.xwing.directory+json",
      body: JSON.stringify({
        ...bootstrap,
        files: [
          ...bootstrap.files,
          {
            name: "browser-upload.txt",
            path: "/browser-upload.txt",
            kind: "file",
            size: 18,
            modified: "2026-07-19T12:00:00Z",
            editable: true,
          },
        ],
      }),
    });
  });

  // A finished upload is background news. It must not take focus from the field
  // the user is typing in, and it must not clear what they have selected.
  await page.getByRole("checkbox", { name: "Select README.md" }).click();
  const filter = page.getByRole("searchbox", { name: "Filter files" });
  await filter.focus();

  await fileInput(page).setInputFiles({
    name: "browser-upload.txt",
    mimeType: "text/plain",
    buffer: Buffer.from("real browser fetch"),
  });

  const upload = page.getByRole("region", { name: "Upload progress" });
  await expect(upload).toContainText("browser-upload.txt");
  await expect(upload).toContainText("Upload complete");
  const progress = upload.getByRole("progressbar", { name: "Upload 100% complete" });
  await expect(progress).toHaveAttribute("aria-valuenow", "100");
  await expect(progress).toHaveAttribute("aria-valuemax", "100");
  await expect(fileRow(page, "browser-upload.txt")).toBeVisible();
  await expect(filter).toBeFocused();
  await expect(page.getByRole("region", { name: "Selection actions" })).toContainText("1 selected");
  await expect.poll(() => directoryRefreshes).toBe(1);
  await expect(page.getByRole("button", { name: "Refresh folder" })).toHaveCount(0);
  await expect(upload).toBeHidden({ timeout: 6000 });
});

test("nested file controls preserve native keys and file commands", async ({ page }) => {
  await page.goto("/");

  const releaseActions = page.getByRole("button", { name: "Actions for releases" });
  const releaseCheckbox = page.getByRole("checkbox", { name: "Select releases" });
  const readmeCheckbox = page.getByRole("checkbox", { name: "Select README.md" });
  await releaseCheckbox.click();
  await readmeCheckbox.click({ modifiers: ["Shift"] });
  await expect(page.getByRole("region", { name: "Selection actions" })).toContainText("2 selected");
  await expect(readmeCheckbox).toBeFocused();
  await expect.poll(() => page.evaluate(() => window.getSelection()?.toString() ?? "")).toBe("");

  await releaseActions.click();
  const details = page.getByRole("menu").getByRole("menuitem", { name: "Details", exact: true });
  await details.focus();
  await page.keyboard.press("Delete");
  const dialog = page.getByRole("alertdialog", { name: "Move 2 items to trash?" });
  await expect(dialog).toBeVisible();
  // Delete is a row shortcut that also fires from inside the open menu; the
  // dialog takes focus while the menu stays mounted behind it.
  await page.keyboard.press("Escape");
  await expect(dialog).not.toBeVisible();
  // Firefox closes the menu with the dialog; Chromium leaves it mounted.
  if ((await page.getByRole("menu").count()) > 0) {
    await page.keyboard.press("Escape");
  }
  await expect(page.getByRole("menu")).toHaveCount(0);

  await page.getByRole("button", { name: /^Name/ }).focus();
  await page.keyboard.press("Delete");
  await expect(dialog).toBeVisible();
  await page.keyboard.press("Escape");
  await fileRow(page, "releases").focus();
  await page.keyboard.press("Escape");
});

test("successful deletion focuses the nearest surviving row", async ({ page }) => {
  await page.goto("/");
  const bootstrap = JSON.parse((await page.locator("#xwing-bootstrap").textContent()) ?? "{}") as {
    files: Array<{ path: string }>;
  };
  let deleted = false;
  await page.route("**/*", async (route) => {
    const request = route.request();
    const path = new URL(request.url()).pathname;
    if (request.method() === "DELETE" && path === "/releases/") {
      deleted = true;
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({ transaction_id: "delete-1" }),
      });
    } else if (request.method() === "POST" && path === "/api/restore/delete-1") {
      deleted = false;
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({ restored: 1 }),
      });
    } else if (
      deleted &&
      request.method() === "GET" &&
      path === "/" &&
      request.headers().accept?.includes("application/vnd.xwing.directory+json")
    ) {
      await route.fulfill({
        status: 200,
        contentType: "application/vnd.xwing.directory+json",
        body: JSON.stringify({
          ...bootstrap,
          files: bootstrap.files.filter((file) => file.path !== "/releases/"),
        }),
      });
    } else await route.continue();
  });

  const releases = fileRow(page, "releases");
  await releases.focus();
  await page.keyboard.press("Delete");
  await page
    .getByRole("alertdialog", { name: "Move 1 item to trash?" })
    .getByRole("button", { name: "Move to trash" })
    .click();

  await expect(releases).toHaveCount(0);
  await expect(fileRow(page, "README.md")).toBeFocused();
  const deletedToast = page.getByRole("status").filter({ hasText: "1 item deleted" });
  await expect(deletedToast).toHaveClass(/xw-toast--success/);
  // The bar carries the countdown for the toast's own lifetime. Its computed
  // duration is clamped to nothing when the user asks for less motion, so assert
  // the value the app sets rather than the one the stylesheet may lower.
  await expect(deletedToast.locator(".toast-timer")).toHaveAttribute(
    "style",
    /animation-duration:\s*10000ms/,
  );
  await deletedToast.getByRole("button", { name: "Undo" }).click();
  await expect(deletedToast).not.toBeVisible();
  const restoredToast = page.getByRole("status").filter({ hasText: "1 item restored" });
  await expect(restoredToast).toHaveClass(/xw-toast--success/);
  await expect(restoredToast.locator(".toast-timer")).toHaveAttribute(
    "style",
    /animation-duration:\s*10000ms/,
  );
  await expect(fileRow(page, "releases")).toBeVisible();
});

test("failed deletion keeps the dialog keyboard-operable", async ({ page }) => {
  await page.route("**/releases/", (route) =>
    route.request().method() === "DELETE"
      ? route.fulfill({
          status: 500,
          contentType: "application/json",
          body: JSON.stringify({ detail: "Storage unavailable" }),
        })
      : route.continue(),
  );
  await page.goto("/");

  await fileRow(page, "releases").focus();
  await page.keyboard.press("Delete");
  const dialog = page.getByRole("alertdialog", { name: "Move 1 item to trash?" });
  const confirm = dialog.getByRole("button", { name: "Move to trash" });
  await confirm.click();

  await expect(dialog.getByRole("alert")).toHaveText("Storage unavailable");
  // A failure must leave focus on an enabled control inside the dialog.
  // Chromium drops focus when the confirm button is disabled; Firefox keeps it
  // on the button once it re-enables, so either Cancel or Delete is acceptable.
  await expect
    .poll(() =>
      page.evaluate(() => {
        const dialogElement = document.querySelector('[role="alertdialog"], [role="dialog"]');
        const active = document.activeElement;
        return Boolean(
          dialogElement &&
          active instanceof HTMLButtonElement &&
          dialogElement.contains(active) &&
          !active.disabled,
        );
      }),
    )
    .toBe(true);
  await page.keyboard.press("Escape");
  await expect(dialog).not.toBeVisible();
});

test("a row can be renamed from its control or with F2", async ({ page }, testInfo) => {
  // The dedicated writable root, and a name unique per invocation: the chromium
  // and firefox projects run this test at the same time against the same server.
  const api = WRITABLE;
  const stamp = `${testInfo.project.name}-${Date.now()}`;
  const original = `e2e-rename-${stamp}.txt`;
  const renamed = `e2e-renamed-${stamp}.txt`;
  const folder = `e2e-dir-${stamp}`;
  const renamedFolder = `${folder}-renamed`;
  await page.request.put(`${api}/${original}`, { data: "hello" });
  await page.request.fetch(`${api}/${folder}/`, { method: "MKCOL" });
  try {
    await page.goto(`${api}/`);
    await expect(fileRow(page, original)).toBeVisible();

    await page.getByRole("button", { name: `Actions for ${original}` }).click();
    await page.getByRole("menu").getByRole("menuitem", { name: "Rename", exact: true }).click();
    const dialog = page.getByRole("dialog", { name: "Rename item" });
    await expect(dialog).toBeVisible();
    const input = dialog.getByRole("textbox");
    await expect(input).toBeFocused();
    await expect(input).toHaveValue(original);

    await input.fill(renamed);
    await dialog.getByRole("button", { name: "Rename", exact: true }).click();

    const renamedRow = fileRow(page, renamed);
    await expect(renamedRow).toBeVisible();
    await expect(fileRow(page, original)).toHaveCount(0);
    await expect(page.getByText(`Renamed to ${renamed}`)).toBeVisible();
    await expect
      .poll(() => renamedRow.evaluate((row) => document.activeElement === row))
      .toBe(true);

    await renamedRow.focus();
    await page.keyboard.press("F2");
    const keyboardDialog = page.getByRole("dialog", { name: "Rename item" });
    await expect(keyboardDialog).toBeVisible();
    await keyboardDialog.getByRole("button", { name: "Cancel" }).click();
    await expect(keyboardDialog).not.toBeVisible();
    await expect(renamedRow).toBeFocused();

    // A folder keeps its trailing slash through the move.
    await page.getByRole("button", { name: `Actions for ${folder}` }).click();
    await page.getByRole("menu").getByRole("menuitem", { name: "Rename", exact: true }).click();
    const folderDialog = page.getByRole("dialog", { name: "Rename item" });
    await folderDialog.getByRole("textbox").fill(renamedFolder);
    await folderDialog.getByRole("button", { name: "Rename", exact: true }).click();
    await expect(fileRow(page, renamedFolder)).toBeVisible();
    await expect(fileRow(page, folder)).toHaveCount(0);
    await expect(fileRow(page, renamed)).toBeVisible();
  } finally {
    await page.request.delete(`${api}/${renamedFolder}`);
    await page.request.delete(`${api}/${folder}`);
    await page.request.delete(`${api}/${renamed}`);
    await page.request.delete(`${api}/${original}`);
  }
});

test("renaming to an exotic name stores exactly that name", async ({ page }, testInfo) => {
  const api = WRITABLE;
  const source = `e2e-exotic-${testInfo.project.name}-${Date.now()}.txt`;
  // A space, an apostrophe, a percent, a hash, a plus and a non-ASCII letter:
  // encodeURIComponent leaves some of these raw while the server re-encodes
  // them, so the client and the server disagree about the path text.
  const exotic = "sp ace'quote%pct#hash+bü.txt";
  await page.request.put(`${api}/${source}`, { data: "payload" });
  try {
    await page.goto(`${api}/`);
    await page.getByRole("button", { name: `Actions for ${source}` }).click();
    await page.getByRole("menu").getByRole("menuitem", { name: "Rename", exact: true }).click();
    const dialog = page.getByRole("dialog", { name: "Rename item" });
    await dialog.getByRole("textbox").fill(exotic);
    await dialog.getByRole("button", { name: "Rename", exact: true }).click();

    const renamedRow = fileRow(page, exotic);
    await expect(renamedRow).toBeVisible();
    await expect(fileRow(page, source)).toHaveCount(0);

    // The server reports the name it stored, whatever encoding it chose for the
    // path, and the bytes are intact.
    const listing = await page.request.get(`${api}/`, {
      headers: { Accept: "application/vnd.xwing.directory+json" },
    });
    const body = (await listing.json()) as { files: Array<{ name: string; path: string }> };
    const stored = body.files.find((file) => file.name === exotic);
    expect(stored).toBeDefined();
    expect(await (await page.request.get(`${api}/${stored!.path.split("/").pop()}`)).text()).toBe(
      "payload",
    );
  } finally {
    await page.request.delete(`${api}/${encodeURIComponent(exotic)}`);
    await page.request.delete(`${api}/${source}`);
  }
});

test("renaming refuses an empty name and never overwrites an existing one", async ({
  page,
}, testInfo) => {
  const api = WRITABLE;
  const stamp = `${testInfo.project.name}-${Date.now()}`;
  const first = `e2e-take-a-${stamp}.txt`;
  const second = `e2e-take-b-${stamp}.txt`;
  await page.request.put(`${api}/${first}`, { data: "a" });
  await page.request.put(`${api}/${second}`, { data: "b" });
  try {
    await page.goto(`${api}/`);
    await page.getByRole("button", { name: `Actions for ${first}` }).click();
    await page.getByRole("menu").getByRole("menuitem", { name: "Rename", exact: true }).click();
    const dialog = page.getByRole("dialog", { name: "Rename item" });
    const input = dialog.getByRole("textbox");

    await input.fill("   ");
    await dialog.getByRole("button", { name: "Rename", exact: true }).click();
    await expect(dialog).toContainText("Enter one valid name.");
    await expect(input).toHaveAttribute("aria-invalid", "true");

    await input.fill(second);
    await dialog.getByRole("button", { name: "Rename", exact: true }).click();
    await expect(dialog.getByRole("alert")).toHaveText("That name is already taken.");
    await expect(dialog).toBeVisible();

    await page.keyboard.press("Escape");
    await expect(dialog).not.toBeVisible();
    await expect(fileRow(page, first)).toBeVisible();
    await expect(fileRow(page, second)).toBeVisible();
    expect(await (await page.request.get(`${api}/${second}`)).text()).toBe("b");
  } finally {
    await page.request.delete(`${api}/${first}`);
    await page.request.delete(`${api}/${second}`);
  }
});

test("editor shell keeps CodeMirror and dirty-buffer guard", async ({ page }) => {
  await page.goto("/README.md?edit");
  const editor = page.getByRole("textbox");
  await expect(editor).toContainText("Browser regression fixture");
  await expect(editor).toBeFocused();
  await editor.press("End");
  await editor.type("\nUpdated");
  await expect(page.getByRole("status", { name: "Unsaved", exact: true })).toBeVisible();
  await page.getByRole("link", { name: "Back to /", exact: true }).click();
  await expect(page.getByRole("alertdialog", { name: "Discard unsaved changes?" })).toContainText(
    "Discard unsaved changes?",
  );
  await page.getByRole("button", { name: "Keep editing" }).click();
  await expect(editor).toContainText("Updated");
});

test("editor discard dialog owns focus and restores it", async ({ page }) => {
  await page.goto("/README.md?edit");
  const editor = page.getByRole("textbox");
  await editor.press("End");
  await editor.type("\nUpdated");

  const back = page.getByRole("link", { name: "Back to /", exact: true });
  await back.focus();
  await page.keyboard.press("Enter");
  const dialog = page.getByRole("alertdialog", { name: "Discard unsaved changes?" });
  await expect(dialog.getByRole("button", { name: "Keep editing" })).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(dialog).not.toBeVisible();
  await expect(back).toBeFocused();
  await expect(editor).toContainText("Updated");
});

test("responsive browser has no horizontal overflow", async ({ page }) => {
  await page.setViewportSize({ width: 375, height: 800 });
  await page.goto("/");
  const overflow = await page.evaluate(
    () => document.documentElement.scrollWidth - document.documentElement.clientWidth,
  );
  expect(overflow).toBe(0);
  await expect(page.getByText("anonymous", { exact: true })).toBeVisible();
  await expect(page.getByRole("button", { name: "Account: anonymous" })).toHaveCount(0);
  await expect(page.getByRole("button", { name: "New folder" })).toBeVisible();
});

// The editor and the console animate their entrance with motion. A missing
// `LazyMotion` provider leaves every `m.*` component at its initial state, so the
// surface renders, passes every DOM assertion, and is still invisible. Paint is
// the assertion that catches that.
test("a motion-driven surface is painted, not just mounted", async ({ page }) => {
  await page.goto("/README.md?edit");
  await expect(page.locator(".editor-app")).toHaveCSS("opacity", "1");
  await expect(page.locator(".editor-app")).toHaveCSS("transform", "none");
});

test("editor controls keep the same appearance across browser engines", async ({ page }) => {
  await page.goto("/README.md?edit");
  const download = page.getByRole("link", { name: "Download", exact: true });
  const save = page.getByRole("button", { name: "Save", exact: true });
  await expect(download).toHaveCSS("color", "rgb(243, 244, 248)");
  await expect(download).toHaveCSS("text-decoration-line", "none");
  await expect(download).toHaveCSS("appearance", "none");
  await expect(save).toBeDisabled();
  await expect(save).toHaveCSS("background-color", "rgb(24, 28, 40)");
  const editor = page.getByRole("textbox", { name: "README.md contents" });
  await editor.click();
  await page.keyboard.type("x");
  await expect(save).toBeEnabled();
  await expect(save).toHaveCSS("background-color", "rgb(124, 58, 237)");
});

test("approved visual states", async ({ page, browserName }) => {
  test.skip(browserName !== "chromium", "Chromium owns deterministic baselines");
  // A fixed listing, because this screenshots the root that other tests add
  // files to and remove files from. Pinning it keeps the baseline about the
  // chrome and the row layout, which is what it is here to protect, instead of
  // about whichever files happened to exist at that moment.
  const files = [
    {
      name: "releases",
      path: "/releases/",
      kind: "directory" as const,
      size: null,
      modified: "2026-07-19T12:26:00+00:00",
      editable: false,
    },
    {
      name: "README.md",
      path: "/README.md",
      kind: "file" as const,
      size: 38,
      modified: "2026-07-19T12:26:00+00:00",
      editable: true,
    },
    {
      name: "checksums.txt",
      path: "/checksums.txt",
      kind: "file" as const,
      size: 12345,
      modified: "2026-07-19T12:20:00+00:00",
      editable: true,
    },
  ];
  await page.setViewportSize({ width: 1440, height: 900 });
  // The route stays installed, so the mobile reload gets the same listing.
  await gotoWithBootstrap(page, { files });
  // These baselines predate the safer default of 2. Set 4 explicitly so the
  // screenshot still protects layout, not the value of a product default.
  await chooseParallel(page, 4);
  await expect(page).toHaveScreenshot("browser-desktop.png", { fullPage: true });
  await openTransfers(page);
  await expect(page).toHaveScreenshot("parallel-menu-desktop.png", { fullPage: true });
  await closeTransfers(page);
  await page.setViewportSize({ width: 375, height: 800 });
  await page.goto("/");
  await chooseParallel(page, 4);
  await expect(page).toHaveScreenshot("browser-mobile.png", { fullPage: true });
});

test("dropping files queues them, and an unreadable drop explains itself", async ({ page }) => {
  await page.goto("/");
  await page.route("**/_upload/**", async (route) => {
    const path = new URL(route.request().url()).pathname;
    if (path === "/_upload/init") {
      return route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          upload_id: "drop",
          chunk_size: 8 * 1024 * 1024,
          concurrency: 4,
          size: 12,
        }),
      });
    }
    if (path.endsWith("/complete")) {
      return route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({ path: "dropped.txt", size: 12 }),
      });
    }
    return route.fulfill({
      status: 200,
      contentType: "application/json",
      body: JSON.stringify({ received: 12, ranges: [[0, 12]], next_offset: 12 }),
    });
  });

  // A drop carrying nothing is what a DLP extension leaves behind; the page
  // has to say so instead of looking broken.
  await page.evaluate(() => {
    const event = new Event("drop", { bubbles: true, cancelable: true });
    Object.defineProperty(event, "dataTransfer", {
      value: { types: ["Files"], items: [], files: [] },
    });
    document.querySelector(".mantine-Dropzone-root")!.dispatchEvent(event);
  });
  await expect(page.getByRole("alert")).toContainText("That drop contained no files");

  await page.locator(".mantine-Dropzone-root").dispatchEvent("drop", {
    bubbles: true,
    cancelable: true,
    dataTransfer: await page.evaluateHandle(() => {
      const transfer = new DataTransfer();
      transfer.items.add(new File(["dropped body"], "dropped.txt", { type: "text/plain" }));
      return transfer;
    }),
  });

  const upload = page.getByRole("region", { name: "Upload progress" });
  await expect(upload).toContainText("dropped.txt");
  await expect(upload).toContainText("Upload complete");
});

test("a drop with a stripped item still uploads from the FileList fallback", async ({ page }) => {
  await page.goto("/");
  await page.route("**/_upload/**", async (route) => {
    const path = new URL(route.request().url()).pathname;
    if (path === "/_upload/init") {
      return route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          upload_id: "fallback",
          chunk_size: 8 * 1024 * 1024,
          concurrency: 4,
          size: 12,
        }),
      });
    }
    if (path.endsWith("/complete")) {
      return route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({ path: "fallback.txt", size: 12 }),
      });
    }
    return route.fulfill({
      status: 200,
      contentType: "application/json",
      body: JSON.stringify({ received: 12, ranges: [[0, 12]], next_offset: 12 }),
    });
  });

  await page.evaluate(() => {
    const event = new Event("drop", { bubbles: true, cancelable: true });
    Object.defineProperty(event, "dataTransfer", {
      value: {
        types: ["Files"],
        items: [{ kind: "file", webkitGetAsEntry: () => null, getAsFile: () => null }],
        files: [new File(["fallbackbody"], "fallback.txt", { type: "text/plain" })],
      },
    });
    document.querySelector(".mantine-Dropzone-root")!.dispatchEvent(event);
  });

  const upload = page.getByRole("region", { name: "Upload progress" });
  await expect(upload).toContainText("fallback.txt");
  await expect(upload).toContainText("Upload complete");
});

test("a cancelled upload can be cleared from the dock", async ({ page }) => {
  await page.goto("/");
  await page.route("**/_upload/**", async (route) => {
    const path = new URL(route.request().url()).pathname;
    if (path === "/_upload/init") {
      return route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          upload_id: "slow",
          chunk_size: 8 * 1024 * 1024,
          concurrency: 1,
          size: 12,
        }),
      });
    }
    if (path.endsWith("/complete")) {
      return route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({ path: "slow.txt", size: 12 }),
      });
    }
    return new Promise(() => {});
  });

  await fileInput(page).setInputFiles({
    name: "slow.txt",
    mimeType: "text/plain",
    buffer: Buffer.from("slow upload"),
  });
  const upload = page.getByRole("region", { name: "Upload progress" });
  await expect(upload).toContainText("slow.txt");
  await upload.getByRole("button", { name: "Cancel slow.txt" }).click();
  await expect(upload).toContainText("Upload cancelled");
  await page.locator('a[data-nav="transfers"]:visible').click();
  const drawer = page.getByRole("dialog", { name: "Transfers" });
  await expect(drawer).toBeVisible();
  await drawer.getByRole("button", { name: "Clear finished" }).click();
  await expect(upload).toHaveCount(0);
  await expect(drawer).toContainText("No transfers");
});

test("shows an in-flight overlay while the archive is built", async ({ page }) => {
  await page.goto("/");

  let release = () => {};
  const held = new Promise<void>((resolve) => {
    release = resolve;
  });
  await page.route("**/_bulk/zip", async (route) => {
    await held;
    return route.fulfill({
      status: 200,
      contentType: "application/zip",
      body: "PK\u0003\u0004zip",
    });
  });
  page.on("download", () => {});

  await page.getByRole("checkbox", { name: "Select README.md" }).click();
  await expect(page.getByRole("region", { name: "Selection actions" })).toContainText("1 selected");
  const zipButton = page.getByRole("button", { name: "Download selection as ZIP" });
  await zipButton.click();

  const overlay = page.getByRole("status").filter({ hasText: "Zipping 1 file" });
  await expect(overlay).toBeVisible();
  await expect(zipButton).toBeDisabled();

  release();
  await expect(overlay).toHaveCount(0);
});

test("a dialog owns the viewport and explains itself", async ({ page }) => {
  await page.goto("/");
  await page.getByRole("button", { name: "Actions for README.md" }).click();
  await page
    .getByRole("menu")
    .getByRole("menuitem", { name: "Move to trash", exact: true })
    .click();

  const dialog = page.getByRole("alertdialog", { name: "Move 1 item to trash?" });
  await expect(dialog).toBeVisible();
  const overlay = page.locator(".mantine-Modal-overlay");
  await expect(overlay).toBeVisible();
  const view = await page.evaluate(() => ({ w: innerWidth, h: innerHeight }));
  const back = (await overlay.boundingBox())!;
  const card = (await page.locator(".mantine-Modal-content").boundingBox())!;
  const description = (await dialog
    .getByText("Items are moved to recoverable trash")
    .boundingBox())!;

  expect(await overlay.evaluate((node) => getComputedStyle(node).position)).toBe("fixed");
  expect(Math.round(back.width)).toBe(view.w);
  expect(Math.round(back.height)).toBe(view.h);
  expect(Math.abs(card.x + card.width / 2 - view.w / 2)).toBeLessThanOrEqual(1);
  expect(Math.abs(card.y + card.height / 2 - view.h / 2)).toBeLessThanOrEqual(1);
  // The description must stay readable rather than collapse into a hidden line.
  expect(description.height).toBeGreaterThan(10);
});

test("listing controls are named and reachable, and the stylesheet keeps its guards", async ({
  page,
}) => {
  await page.goto("/");

  // The skip link is off-screen until focused, then it must be usable.
  const skip = page.getByRole("link", { name: "Skip to files" });
  await skip.focus();
  await expect(skip).toBeFocused();

  await expect(page.getByRole("menu")).toHaveCount(0);
  await page.getByRole("button", { name: "Actions for README.md" }).click();
  const menu = page.getByRole("menu");
  await expect(menu.getByRole("menuitem", { name: "Download", exact: true })).toBeVisible();
  await expect(menu.getByRole("menuitem", { name: "Rename", exact: true })).toBeVisible();
  await expect(menu.getByRole("menuitem", { name: "Move to trash", exact: true })).toBeVisible();
  await page.keyboard.press("Escape");

  const selectAll = page.getByRole("checkbox", { name: "Select all" });
  await selectAll.click();
  await expect(selectAll).toBeChecked();
  await expect(page.getByRole("button", { name: "Download selection as ZIP" })).toBeVisible();
  await expect(
    page
      .getByRole("region", { name: "Selection actions" })
      .getByRole("button", { name: "Delete", exact: true }),
  ).toBeVisible();

  const css = await page.evaluate(() => {
    const out: string[] = [];
    for (const sheet of Array.from(document.styleSheets)) {
      try {
        for (const rule of Array.from(sheet.cssRules)) out.push(rule.cssText);
      } catch {
        // A stylesheet the page cannot read is skipped rather than hidden.
      }
    }
    return out.join("\n");
  });
  // Without this the page rubber-bands when a drag overshoots it.
  expect(css).toContain("overscroll-behavior: none");
  expect(css).toMatch(/@keyframes xw-spin/);
});

test("an empty folder invites the next step and sorting survives a reload", async ({ page }) => {
  await page.goto(`${WRITABLE}/`);

  await page.getByRole("button", { name: "Name, not sorted" }).click();
  await expect(page.getByRole("button", { name: /^Name, ascending/ })).toBeVisible();
  await page.reload();
  await expect(page.getByRole("button", { name: /^Name, ascending/ })).toBeVisible();

  const folder = `e2e-empty-${Date.now()}`;
  await page.getByRole("button", { name: "New folder" }).click();
  const dialog = page.getByRole("dialog", { name: "New folder" });
  await dialog.getByRole("textbox").fill(folder);
  await dialog.getByRole("button", { name: "Create folder" }).click();

  const row = fileRow(page, folder);
  await expect(row).toBeVisible();
  await row.dblclick();

  await expect(page.getByText("This folder is empty")).toBeVisible();
  await expect(page.getByRole("button", { name: "Upload files" })).toBeEnabled();

  await page
    .getByRole("navigation", { name: "Breadcrumb" })
    .getByRole("link", { name: "Root", exact: true })
    .click();
  await page.getByRole("checkbox", { name: `Select ${folder}` }).click();
  await page
    .getByRole("region", { name: "Selection actions" })
    .getByRole("button", { name: "Delete", exact: true })
    .click();
  const confirm = page.getByRole("alertdialog", { name: "Move 1 item to trash?" });
  await confirm.getByRole("button", { name: "Move to trash" }).click();
  await expect(fileRow(page, folder)).toHaveCount(0);
});

test("the editor reports saves in a live region and Escape returns to the folder", async ({
  page,
}) => {
  const path = `${WRITABLE}/e2e-editor.txt`;
  await page.request.put(path, { data: "start" });
  try {
    await page.goto(`${path}?edit`);
    const editor = page.getByRole("textbox");
    await expect(editor).toContainText("start");
    await editor.press("End");
    await editor.type("\nmore");
    await page.getByRole("button", { name: "Save", exact: true }).click();

    // Scoped to the editor's header: the save toast also announces "Saved".
    await expect(page.locator(".xw-editor-header").getByRole("status")).toContainText("Saved");
    await page.keyboard.press("Escape");
    await expect(page).toHaveURL(/\/$/);
  } finally {
    await page.request.delete(path);
  }
});

test.describe("limited access server", () => {
  test("read-only folders explain the limits instead of offering dead controls", async ({
    page,
  }) => {
    await page.goto("http://127.0.0.1:8991/");

    await expect(
      page.getByText("Read-only access. Uploads, folder creation, rename and delete are disabled."),
    ).toBeVisible();
    await expect(page.getByRole("button", { name: "Upload", exact: true })).toBeDisabled();
    await expect(page.getByRole("button", { name: "New folder" })).toBeDisabled();

    // Policy-disabled row actions are disabled in the menu; downloads stay live.
    await page.getByRole("button", { name: "Actions for oversized.txt" }).click();
    const menu = page.getByRole("menu");
    const rename = menu.getByRole("menuitem", { name: "Rename", exact: true });
    await expect(rename).toBeDisabled();
    await expect(rename).toHaveAttribute("aria-disabled", "true");
    await expect(menu.getByRole("menuitem", { name: "Move to trash", exact: true })).toBeDisabled();
    await expect(menu.getByRole("menuitem", { name: "Download", exact: true })).toBeEnabled();

    await page.goto("http://127.0.0.1:8991/empty/");
    await expect(page.getByText("This folder is empty")).toBeVisible();
    await expect(page.getByText("You have read-only access here.")).toBeVisible();
    await expect(page.getByRole("button", { name: "Upload", exact: true })).toBeDisabled();
  });

  test("a file too large to edit opens as a read-only preview", async ({ page }) => {
    await page.goto("http://127.0.0.1:8991/oversized.txt?edit");

    await expect(page.getByText("Read-only access", { exact: true })).toBeVisible();
    await expect(page.getByText("Saving is disabled.")).toBeVisible();
    await expect(page.getByText("Preview truncated")).toBeVisible();
    await expect(page.getByText(/Showing first 1\.0 MB of 34\.0 MB/)).toBeVisible();
    await expect(page.getByRole("button", { name: "Save", exact: true })).toBeDisabled();
    // Nothing in the editor accepts typing when the file is only previewed.
    await expect(page.locator(".cm-content[contenteditable=true]")).toHaveCount(0);
  });
});

test.describe("restricted permissions", () => {
  const writeWithoutDelete = { read: true, write: true, delete: false };
  const deleteWithoutWrite = { read: true, write: false, delete: true };

  test("a partial restriction is explained instead of being called read-only", async ({ page }) => {
    await gotoWithBootstrap(page, { permissions: writeWithoutDelete });

    // Uploading is still allowed, so the notice must not claim read-only access.
    await expect(
      page.getByText("Renaming and deleting are disabled for your account."),
    ).toBeVisible();
    await expect(page.getByText(/Read-only access/)).toHaveCount(0);
    await expect(page.getByRole("button", { name: "Upload", exact: true })).toBeEnabled();
    await expect(page.getByRole("button", { name: "New folder" })).toBeEnabled();

    // Every control this profile disables looks disabled, and the ones a
    // keyboard user can reach point at the notice that explains them.
    await page.getByRole("button", { name: "Actions for README.md" }).click();
    const menu = page.getByRole("menu");
    const rename = menu.getByRole("menuitem", { name: "Rename", exact: true });
    await expect(rename).toBeDisabled();
    await expect(rename).toHaveCSS("opacity", "0.6");
    await expect(rename).toHaveCSS("cursor", "not-allowed");
    const rowDelete = menu.getByRole("menuitem", { name: "Move to trash", exact: true });
    await expect(rowDelete).toBeDisabled();
    await expect(rowDelete).toHaveCSS("opacity", "0.6");
    const download = menu.getByRole("menuitem", { name: "Download", exact: true });
    await expect(download).toBeEnabled();
    await expect(download).toHaveCSS("opacity", "1");
    await expect(download).toHaveCSS("cursor", "pointer");
    await page.keyboard.press("Escape");

    await page.getByRole("checkbox", { name: "Select README.md" }).click();
    const inspector = page.getByRole("complementary", { name: "File details" });
    const inspectorRename = inspector.getByRole("button", { name: "Rename", exact: true });
    await expect(inspectorRename).toBeDisabled();
    await expect(inspectorRename).toHaveAttribute("aria-describedby", "permission-notice");
    await expect(inspectorRename).toHaveCSS("opacity", "0.48");
    await expect(inspectorRename).toHaveCSS("cursor", "not-allowed");
    const inspectorDelete = inspector.getByRole("button", { name: "Move to trash", exact: true });
    await expect(inspectorDelete).toBeDisabled();
    await expect(inspectorDelete).toHaveAttribute("aria-describedby", "permission-notice");
    await expect(inspectorDelete).toHaveCSS("opacity", "0.45");
    const inspectorDownload = inspector.getByRole("link", { name: "Download file", exact: true });
    await expect(inspectorDownload).toBeEnabled();
    await expect(inspectorDownload).toHaveCSS("cursor", "pointer");

    const toolbarDelete = page
      .getByRole("region", { name: "Selection actions" })
      .getByRole("button", { name: "Delete", exact: true });
    await expect(toolbarDelete).toBeDisabled();
    await expect(toolbarDelete).toHaveAttribute("aria-describedby", "permission-notice");
    await expect(page.getByRole("button", { name: "Download selection as ZIP" })).toBeEnabled();

    // No aria-describedby anywhere on the page points at a missing element.
    const dangling = await page.evaluate(() =>
      [...document.querySelectorAll("[aria-describedby]")]
        .flatMap((element) => element.getAttribute("aria-describedby")!.split(/\s+/))
        .filter((id) => !document.getElementById(id)),
    );
    expect(dangling).toEqual([]);
  });

  test("a delete-only account can delete but is not told it is read-only", async ({ page }) => {
    await gotoWithBootstrap(page, { permissions: deleteWithoutWrite });

    // Rename is a move, so it also needs write; delete does not.
    await expect(
      page.getByText("Uploads, folder creation and renaming are disabled for your account."),
    ).toBeVisible();
    await expect(page.getByText(/Read-only access/)).toHaveCount(0);
    await expect(page.getByRole("button", { name: "Upload", exact: true })).toBeDisabled();
    await expect(page.getByRole("button", { name: "New folder" })).toBeDisabled();
    await page.getByRole("button", { name: "Actions for README.md" }).click();
    const menu = page.getByRole("menu");
    const rename = menu.getByRole("menuitem", { name: "Rename", exact: true });
    await expect(rename).toBeDisabled();
    await expect(rename).toHaveCSS("opacity", "0.6");
    // Deletion stays available, so it must not be dimmed.
    const rowDelete = menu.getByRole("menuitem", { name: "Move to trash", exact: true });
    await expect(rowDelete).toBeEnabled();
    await expect(rowDelete).toHaveCSS("opacity", "1");
    await page.keyboard.press("Escape");
    await page.getByRole("checkbox", { name: "Select README.md" }).click();
    await expect(
      page
        .getByRole("region", { name: "Selection actions" })
        .getByRole("button", { name: "Delete", exact: true }),
    ).toBeEnabled();
  });

  test("an empty folder does not offer an invitation the account cannot take", async ({ page }) => {
    await gotoWithBootstrap(page, { permissions: deleteWithoutWrite, files: [] });

    await expect(page.getByText("This folder is empty")).toBeVisible();
    await expect(page.getByText("You don't have permission to add files here.")).toBeVisible();
    await expect(page.getByRole("button", { name: "Upload files" })).toHaveCount(0);
    await expect(page.getByRole("button", { name: "Upload", exact: true })).toBeDisabled();
  });

  test("F2 opens nothing when renaming is not allowed", async ({ page }) => {
    await gotoWithBootstrap(page, { permissions: writeWithoutDelete });

    const row = fileRow(page, "README.md");
    await row.focus();
    await page.keyboard.press("F2");
    await expect(page.getByRole("dialog")).toHaveCount(0);
    await expect(row).toBeFocused();
  });
});

/**
 * A control that is only an icon names itself with `aria-label` and shows a
 * short hint on hover.
 */
test("an icon-only control names itself and shows the same words in a hover hint", async ({
  page,
}) => {
  await page.goto("/");

  const trigger = page.getByRole("button", { name: "Actions for README.md" });
  const hint = page.getByRole("tooltip");
  await expect(hint).toHaveCount(0);

  await trigger.hover();
  await expect(hint).toHaveText("File actions");
  await expect(hint).toHaveCSS("transform", "none");
  // The trigger sits at the right edge of its row, so the hint has to stay
  // inside the viewport rather than sit off the side of it.
  await expect
    .poll(() =>
      hint.evaluate((element) => {
        const box = element.getBoundingClientRect();
        return box.left >= 0 && box.right <= window.innerWidth && box.top >= 0;
      }),
    )
    .toBe(true);

  // WCAG 1.4.13: a hint that opens on hover is dismissible without moving the
  // pointer or the focus.
  await page.keyboard.press("Escape");
  await expect(hint).toHaveCount(0);
  await expect(trigger).toHaveAttribute("aria-label", "Actions for README.md");
});

/**
 * Enter in the New folder dialog. Two things used to go wrong. A second Enter
 * submitted the form again, hit the 405 for the folder the first one had just
 * made and reopened the dialog with an error about a success. And a key still
 * held when the dialog closed auto-repeated onto the row that had just taken
 * focus, which opened the folder that had just been made.
 */
test("creating a folder with Enter submits once and never opens the folder", async ({ page }) => {
  await page.goto(`${WRITABLE}/`);
  // Hold the MKCOL answer until both presses have been delivered, so the second
  // Enter lands on the dialog while it is pending — that is the guard under test.
  // A second press that arrives after the dialog is gone is a real press on the
  // row that took focus, and opening the folder is then the right answer.
  await page.route("**/*", async (route) => {
    if (route.request().method() !== "MKCOL") return route.continue();
    await page.waitForTimeout(400);
    return route.continue();
  });
  // Sorted by name the new folder is not the top row, so focus landing on it
  // cannot be mistaken for "focus the first row".
  await page.getByRole("button", { name: "Name, not sorted" }).click();
  const stamp = Date.now();
  const first = `zz-e2e-enter-a-${stamp}`;
  const second = `zz-e2e-enter-b-${stamp}`;
  try {
    await page.getByRole("button", { name: "New folder" }).click();
    const dialog = page.getByRole("dialog", { name: "New folder" });
    await dialog.getByRole("textbox", { name: "Folder name" }).fill(first);
    await page.keyboard.press("Enter");
    await page.keyboard.press("Enter");
    await expect(dialog).toHaveCount(0);
    await expect(fileRow(page, first)).toBeFocused();
    await expect(page.locator("[role=alert]")).toHaveCount(0);
    await expect(page).toHaveURL(/\/$/);

    // Hold Enter through the hand-over: the first keydown submits from the
    // field, every one after it is an auto-repeat that lands on the new row.
    await page.getByRole("button", { name: "New folder" }).click();
    await dialog.getByRole("textbox", { name: "Folder name" }).fill(second);
    await page.keyboard.down("Enter");
    await expect(fileRow(page, second)).toBeFocused();
    await page.keyboard.down("Enter");
    await page.keyboard.down("Enter");
    await page.keyboard.up("Enter");
    await expect(page).toHaveURL(/\/$/);
  } finally {
    await page.request.delete(`${WRITABLE}/${first}/`);
    await page.request.delete(`${WRITABLE}/${second}/`);
  }
});

// `.xw-app button{color:inherit}` once outranked every single-class `text-*`
// utility on a button, so a label took whatever colour its parent had: inside an
// empty folder the primary action came out muted grey on violet.
test("buttons keep the label colour their own class gives them", async ({ page }) => {
  const folder = `e2e-empty-colour-${Date.now()}`;
  await page.request.fetch(`${WRITABLE}/${folder}/`, { method: "MKCOL" });
  try {
    await page.goto(`${WRITABLE}/${folder}/`);
    await expect(page.getByText("This folder is empty")).toBeVisible();
    const invite = page.getByRole("button", { name: "Upload files" });
    await expect(invite).toHaveCSS("color", "rgb(243, 244, 248)");
  } finally {
    await page.request.delete(`${WRITABLE}/${folder}/`);
  }

  await page.goto("/");
  await expect(page.getByRole("button", { name: "Upload", exact: true })).toHaveCSS(
    "color",
    "rgb(255, 255, 255)",
  );
  await page.getByRole("checkbox", { name: "Select README.md" }).click();
  const selection = page.getByRole("region", { name: "Selection actions" });
  await expect(selection.getByRole("button", { name: "Delete", exact: true })).toHaveCSS(
    "color",
    "rgb(255, 135, 135)",
  );
  await expect(selection.getByRole("button", { name: "Clear selection" })).toHaveCSS(
    "color",
    "rgb(255, 255, 255)",
  );
});

// Only Regular and Bold of JetBrains Mono ship. Mono text at 600 (the current
// crumb, upload percentages) needs the Bold face declared, or the browser
// smears the Regular outlines to fake it.
test("monospace emphasis uses a real bold face", async ({ page }) => {
  await page.goto("/releases/");
  await expect
    .poll(() =>
      page.evaluate(() =>
        [...document.fonts]
          .filter((face) => face.status === "loaded")
          .map((face) => `${face.family} ${face.weight}`),
      ),
    )
    .toContain("JetBrains Mono 700");
});

// The editor draws its lines at a whole-pixel pitch. A fractional pitch lands
// alternate baselines between device pixels, which is what reads as soft text.
test("editor lines sit a whole number of pixels apart", async ({ page }) => {
  await page.goto("/README.md?edit");
  await expect(page.locator(".cm-line").nth(2)).toBeVisible();
  // The pitch is a layout measurement, so wait for the faces the editor draws
  // with: reading the first painted frame under load measured a line box the
  // font had not settled into yet.
  await page.evaluate(() => document.fonts.ready);
  await expect
    .poll(() =>
      page.evaluate(() => {
        const tops = [...document.querySelectorAll(".cm-line")]
          .slice(0, 3)
          .map((line) => line.getBoundingClientRect().top);
        return tops.slice(1).map((top, index) => top - tops[index]!);
      }),
    )
    .toEqual([26, 26]);
});

// CodeMirror scopes its theme as `.ͼ1 .cm-panel.cm-search …`, three classes deep.
// The editor's own two-class selectors never beat it, so the panel kept
// CodeMirror's cramped padding and every field its stray margin.
test("the search panel wears the spacing the editor stylesheet gives it", async ({ page }) => {
  await page.goto("/README.md?edit");
  await page.locator(".cm-content").click();
  await page.keyboard.press("ControlOrMeta+f");
  const panel = page.locator(".cm-panel.cm-search");
  await expect(panel).toBeVisible();
  await expect(panel).toHaveCSS("padding", "5px 36px 5px 10px");
  await expect(panel.locator("input.cm-textfield").first()).toHaveCSS("margin", "0px");
  await expect(panel.locator("button.cm-button").first()).toHaveCSS("margin", "0px");
});

// The editor bootstrap used to be read in text mode, which translates CRLF to LF
// before the page ever sees the file: CodeMirror then held LF and saving rewrote
// every line of a Windows file. The bootstrap now keeps the bytes, so the ending
// the file arrived with is what a save writes back.
test("the editor preserves a file's CRLF line endings on save", async ({ page }) => {
  const path = `${WRITABLE}/e2e-crlf-${Date.now()}.txt`;
  await page.request.fetch(path, { method: "PUT", data: "one\r\ntwo\r\n" });
  try {
    await page.goto(`${path}?edit`);
    const editor = page.getByRole("textbox");
    await expect(editor).toContainText("one");
    await editor.click();
    await page.keyboard.press("Control+End");
    await page.keyboard.type("three");
    await page.getByRole("button", { name: "Save", exact: true }).click();
    await expect(page.getByRole("status", { name: "Saved", exact: true })).toBeVisible();

    const saved = await page.request.get(path);
    expect(await saved.text()).toBe("one\r\ntwo\r\nthree");
  } finally {
    await page.request.delete(path);
  }
});

// The menu is `fixed`, so what it has to stay inside is the viewport, not the
// table's scroll container: it used to be clipped by the container, and a row
// near the bottom edge opened a menu with its lower items cut off below the
// fold. The side it opens on is measured now.
test("the row actions menu stays inside the viewport at the bottom edge", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 700 });
  const files = Array.from({ length: 24 }, (_, index) => ({
    name: `row-${index}.txt`,
    path: `/row-${index}.txt`,
    kind: "file" as const,
    size: 10,
    modified: "2026-07-19T12:00:00Z",
    editable: true,
  }));
  await gotoWithBootstrap(page, { files });

  const target = await page.evaluate(() => {
    const scroller = document.querySelector(".xw-table-scroll")!;
    scroller.scrollTop = 0;
    const box = scroller.getBoundingClientRect();
    const rows = [...document.querySelectorAll<HTMLElement>("tbody tr[data-row-index]")].filter(
      (row) => {
        const r = row.getBoundingClientRect();
        return r.top >= box.top && r.bottom <= box.bottom;
      },
    );
    return rows[rows.length - 1]!.querySelector<HTMLElement>("[data-name]")!.dataset.name!;
  });

  await page.getByRole("button", { name: `Actions for ${target}` }).click();
  const menu = page.getByRole("menu");
  await expect(menu).toBeVisible();
  await expect(menu).toHaveCSS("opacity", "1");
  const state = await menu.evaluate((element) => {
    const box = element.getBoundingClientRect();
    return {
      outside: Math.max(
        0,
        Math.round(box.bottom - window.innerHeight),
        Math.round(-box.top),
        Math.round(box.right - window.innerWidth),
        Math.round(-box.left),
      ),
      itemsInside: [...element.querySelectorAll<HTMLElement>('[role="menuitem"]')].map((child) => {
        const r = child.getBoundingClientRect();
        return r.top >= 0 && r.bottom <= window.innerHeight;
      }),
    };
  });
  expect(state.outside).toBe(0);
  expect(state.itemsInside.length).toBeGreaterThan(0);
  expect(state.itemsInside.every(Boolean)).toBe(true);
});

test("clicking outside the row actions menu closes it", async ({ page }) => {
  await page.goto("/");
  await page.getByRole("button", { name: "Actions for README.md" }).click();
  const menu = page.getByRole("menu");
  await expect(menu).toBeVisible();
  await page.mouse.click(50, 300);
  await expect(menu).toHaveCount(0);
});

test("a row opens its actions menu from the trigger by keyboard", async ({ page }) => {
  await page.goto("/");
  const trigger = page.getByRole("button", { name: "Actions for README.md" });

  await trigger.focus();
  await page.keyboard.press("Enter");
  const menu = page.getByRole("menu");
  await expect(menu).toBeVisible();
  await expect(trigger).toHaveAttribute("aria-expanded", "true");
  await expect
    .poll(() => page.evaluate(() => document.activeElement?.closest('[role="menu"]') !== null))
    .toBe(true);
  await page.keyboard.press("ArrowDown");
  await expect(menu.getByRole("menuitem", { name: "Open in Editor", exact: true })).toBeFocused();

  await page.keyboard.press("Escape");
  await expect(menu).toHaveCount(0);
  await expect(trigger).toBeFocused();

  // Space opens the same menu on the trigger.
  await page.keyboard.press("Space");
  const reopened = page.getByRole("menu");
  await expect(reopened).toBeVisible();
  await expect(trigger).toHaveAttribute("aria-expanded", "true");
  await expect
    .poll(() => page.evaluate(() => document.activeElement?.closest('[role="menu"]') !== null))
    .toBe(true);
  await page.keyboard.press("ArrowDown");
  await expect(
    reopened.getByRole("menuitem", { name: "Open in Editor", exact: true }),
  ).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(reopened).toHaveCount(0);
  await expect(trigger).toBeFocused();
  await expect(trigger).toHaveAttribute("aria-expanded", "false");
});

test("the actions menu walks its entries with the arrow keys", async ({ page }) => {
  await page.goto("/");
  const trigger = page.getByRole("button", { name: "Actions for README.md" });
  await trigger.focus();
  await page.keyboard.press("Enter");
  await expect(page.getByRole("menu")).toBeVisible();

  const menu = page.getByRole("menu");
  const open = menu.getByRole("menuitem", { name: "Open in Editor", exact: true });
  const download = menu.getByRole("menuitem", { name: "Download", exact: true });
  const details = menu.getByRole("menuitem", { name: "Details", exact: true });
  const rename = menu.getByRole("menuitem", { name: "Rename", exact: true });
  const trash = menu.getByRole("menuitem", { name: "Move to trash", exact: true });

  await page.keyboard.press("ArrowDown");
  await expect(open).toBeFocused();
  await page.keyboard.press("ArrowDown");
  await expect(download).toBeFocused();
  await page.keyboard.press("ArrowDown");
  await expect(details).toBeFocused();
  await page.keyboard.press("ArrowDown");
  await expect(rename).toBeFocused();
  await page.keyboard.press("ArrowDown");
  await expect(trash).toBeFocused();
  // Both ends wrap, which is what a menu is expected to do.
  await page.keyboard.press("ArrowDown");
  await expect(open).toBeFocused();
  await page.keyboard.press("ArrowUp");
  await expect(trash).toBeFocused();
  await page.keyboard.press("Home");
  await expect(open).toBeFocused();
  await page.keyboard.press("End");
  await expect(trash).toBeFocused();
});

/**
 * Opening another row's menu replaces the first one. A click where the old
 * entries sat must not act on the row the user has already moved on from.
 */
test("switching rows replaces the open row menu", async ({ page }) => {
  const files = Array.from({ length: 12 }, (_, index) => ({
    name: `row-${index}.txt`,
    path: `/row-${index}.txt`,
    kind: "file" as const,
    size: 10,
    modified: "2026-07-19T12:00:00Z",
    editable: true,
  }));
  await gotoWithBootstrap(page, { files });

  await page.getByRole("button", { name: "Actions for row-0.txt" }).click();
  const abandoned = (await page
    .getByRole("menu")
    .getByRole("menuitem", { name: "Rename", exact: true })
    .boundingBox())!;
  expect(abandoned.height).toBeGreaterThan(0);

  await page.getByRole("button", { name: "Actions for row-8.txt" }).click();
  await expect(page.getByRole("menu")).toHaveCount(1);

  await page.mouse.click(abandoned.x + abandoned.width / 2, abandoned.y + abandoned.height / 2);
  await expect(page.getByRole("dialog")).toHaveCount(0);

  await page.getByRole("button", { name: "Actions for row-8.txt" }).click();
  await page
    .getByRole("menu")
    .getByRole("menuitem", { name: "Move to trash", exact: true })
    .click();
  await expect(page.getByRole("alertdialog", { name: "Move 1 item to trash?" })).toBeVisible();
});

/**
 * The file table is a scroll container, so anything a row draws past its right
 * edge becomes sideways scroll — and in Gecko, which draws a classic 12px bar for
 * it, a bar along the bottom of the listing. The row's actions trigger carries a
 * 40px hit area that is translated 5px at rest, which put 3px of it outside the
 * row. Chromium reports the overflow but never makes it scrollable, so only the
 * measurement catches it there.
 */
test("an empty folder keeps the select-all control unchecked", async ({ page }) => {
  await gotoWithBootstrap(page, { files: [] });
  await expect(page.getByText("This folder is empty")).toBeVisible();
  await expect(page.getByRole("checkbox", { name: "Select all" })).not.toBeChecked();
});

test("the file table has nothing to scroll sideways at rest", async ({ page }) => {
  await page.goto("/");
  await expect(fileRow(page, "README.md")).toBeVisible();
  const table = page.locator(".xw-table-scroll");

  for (const width of [1280, 700]) {
    await page.setViewportSize({ width, height: 800 });
    await expect
      .poll(() => table.evaluate((element) => element.scrollWidth - element.clientWidth), {
        message: `${width}px wide`,
      })
      .toBe(0);
  }

  await page.setViewportSize({ width: 375, height: 800 });
  await expect(page.getByRole("region", { name: "Files" })).toBeVisible();
  await expect
    .poll(() =>
      page.evaluate(
        () => document.documentElement.scrollWidth - document.documentElement.clientWidth,
      ),
    )
    .toBe(0);
});

/**
 * A menu entry that opens a dialog closes the menu first: the menu is a transient
 * overlay and the dialog owns the screen. It used to stay mounted behind the
 * dialog — only so the dialog's focus trap could hand focus back to an entry —
 * and was still open after the dialog was cancelled. Focus goes back to what
 * opened the menu instead, which the dialog's trap restores because it records
 * whatever has focus when it mounts.
 */
test("choosing a row action closes the menu, and cancelling its dialog gives focus back", async ({
  page,
}) => {
  await page.goto("/");
  const trigger = page.getByRole("button", { name: "Actions for README.md" });

  await trigger.click();
  await page.getByRole("menu").getByRole("menuitem", { name: "Rename", exact: true }).click();
  await expect(page.getByRole("dialog", { name: "Rename item" })).toBeVisible();
  await expect(page.getByRole("menu")).toHaveCount(0);

  await page.keyboard.press("Escape");
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await expect(trigger).toBeFocused();
  await expect(page.getByRole("menu")).toHaveCount(0);
});

/**
 * The row menu is portalled to <body>, outside `.xw-app` — which is where the shared
 * focus ring, the row's hover and the trigger's focus-within reveal all live. Each
 * of them used to quietly stop reaching it.
 */
test("the open row menu keeps the app's focus ring", async ({ page }) => {
  await page.goto("/");
  const trigger = page.getByRole("button", { name: "Actions for README.md" });
  await trigger.focus();
  await page.keyboard.press("Enter");
  await expect(page.getByRole("menu")).toBeVisible();
  await page.keyboard.press("ArrowDown");
  const first = page
    .getByRole("menu")
    .getByRole("menuitem", { name: "Open in Editor", exact: true });
  await expect(first).toBeFocused();
  await expect(first).toHaveCSS("outline-style", "solid");
  await expect(first).toHaveCSS("outline-width", "2px");
  await expect(first).toHaveCSS("outline-color", "rgb(124, 58, 237)");
});

test("the row menu acts on the row whose trigger opened it", async ({ page }) => {
  await page.goto("/");
  await page.getByRole("button", { name: "Actions for README.md" }).click();
  await page.getByRole("menu").getByRole("menuitem", { name: "Details", exact: true }).click();
  const inspector = page.getByRole("complementary", { name: "File details" });
  await expect(inspector).toBeVisible();
  await expect(inspector).toContainText("README.md");
  await expect(inspector).toContainText("Markdown");
});

test("Tab stays inside the open row menu and Escape returns focus to the trigger", async ({
  page,
}) => {
  await page.goto("/");
  const trigger = page.getByRole("button", { name: "Actions for README.md" });
  await trigger.focus();
  await page.keyboard.press("Enter");
  const menu = page.getByRole("menu");
  await expect(menu).toBeVisible();
  await page.keyboard.press("ArrowDown");
  await expect(menu.getByRole("menuitem", { name: "Open in Editor", exact: true })).toBeFocused();

  await page.keyboard.press("Tab");
  await expect(menu).toBeVisible();
  expect(await page.evaluate(() => document.activeElement?.closest('[role="menu"]') !== null)).toBe(
    true,
  );

  await page.keyboard.press("Escape");
  await expect(menu).toHaveCount(0);
  await expect(trigger).toBeFocused();
});

test("scrolling the listing keeps the open row menu inside the viewport", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 520 });
  const files = Array.from({ length: 40 }, (_, index) => ({
    name: `row-${index}.txt`,
    path: `/row-${index}.txt`,
    kind: "file" as const,
    size: 10,
    modified: "2026-07-19T12:00:00Z",
    editable: true,
  }));
  await gotoWithBootstrap(page, { files });
  await page.getByRole("button", { name: "Actions for row-2.txt" }).click();
  const menu = page.getByRole("menu");
  await expect(menu).toBeVisible();
  // Away from the menu, so the wheel reaches the listing and not the page.
  await page.mouse.move(100, 420);
  await page.mouse.wheel(0, 300);
  await expect(menu).toBeVisible();
  await expect
    .poll(async () =>
      menu.evaluate((element) => {
        const rect = element.getBoundingClientRect();
        return rect.top >= 0 && rect.bottom <= window.innerHeight;
      }),
    )
    .toBe(true);
  await page.keyboard.press("Escape");
});

test("the row actions trigger announces when its menu is open", async ({ page }) => {
  await page.goto("/");
  const trigger = page.getByRole("button", { name: "Actions for README.md" });
  await expect(trigger).toHaveAttribute("aria-expanded", "false");
  await trigger.click();
  await expect(page.getByRole("menu")).toBeVisible();
  await expect(trigger).toHaveAttribute("aria-expanded", "true");
  await page.keyboard.press("Escape");
  await expect(page.getByRole("menu")).toHaveCount(0);
  await expect(trigger).toHaveAttribute("aria-expanded", "false");
});

/**
 * The table draws its scrollbar with the standard properties, so the bar is
 * thin and app-coloured in every engine instead of falling back to the
 * platform's own bar.
 */
test("the file table draws its own thin scrollbar", async ({ page, browserName }) => {
  await page.setViewportSize({ width: 1280, height: 520 });
  const files = Array.from({ length: 40 }, (_, index) => ({
    name: `row-${index}.txt`,
    path: `/row-${index}.txt`,
    kind: "file" as const,
    size: 10,
    modified: "2026-07-19T12:00:00Z",
    editable: true,
  }));
  await gotoWithBootstrap(page, { files });
  const table = page.locator(".xw-table-scroll");
  await expect(table).toBeVisible();
  const bar = await table.evaluate((element) => {
    const style = getComputedStyle(element);
    return {
      scrolls: element.scrollHeight > element.clientHeight,
      standardWidth: style.scrollbarWidth,
      standardColor: style.scrollbarColor,
    };
  });
  expect(bar.scrolls).toBe(true);
  if (browserName !== "firefox") {
    // Playwright's Firefox reports `none` whatever the page says; its colour
    // pair still shows the standard properties applied.
    expect(bar.standardWidth).toBe("thin");
  }
  expect(bar.standardColor).not.toBe("auto");
});
