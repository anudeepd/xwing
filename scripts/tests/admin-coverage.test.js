import { act } from "../../frontend/node_modules/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const alice = { username: "alice", permissions: { read: true, write: false, delete: false } };
const bob = { username: "bob", permissions: { read: true, write: true, delete: true } };
const transactions = [
  {
    transaction_id: "tx-one",
    user: "alice",
    created: "2026-08-01T12:00:00+00:00",
    size: 12,
    items: [{ path: "/one.txt", kind: "file", size: 12 }],
  },
  {
    transaction_id: "tx-two",
    user: "bob",
    created: "2026-08-01T12:01:00+00:00",
    size: 24,
    items: [
      { path: "/two.txt", kind: "file", size: 12 },
      { path: "/folder", kind: "directory", size: 12 },
    ],
  },
];

const activityEvents = [
  {
    occurred_at: "2026-08-01T12:06:00+00:00",
    username: "alice",
    method: "upload",
    path: "/one.txt",
    details: JSON.stringify({ bytes: 2048 }),
    status_code: 200,
    duration_ms: 1,
  },
  {
    occurred_at: "2026-08-01T12:05:00+00:00",
    username: "alice",
    method: "admin_user_upsert",
    path: "/api/admin/users",
    details: JSON.stringify({ username: "carol" }),
    status_code: 200,
    duration_ms: 1,
  },
  {
    occurred_at: "2026-08-01T12:04:00+00:00",
    username: "alice",
    method: "bulk_delete",
    path: "/_bulk/delete",
    details: JSON.stringify({ count: 2, paths: ["/a.txt", "/b.txt"] }),
    status_code: 200,
    duration_ms: 1,
  },
  {
    occurred_at: "2026-08-01T12:03:00+00:00",
    username: "alice",
    method: "custom_thing",
    path: "/moved.txt",
    details: "{bad json",
    status_code: 404,
    duration_ms: 1,
  },
];

function json(body, status = 200, url = "http://xwing.test/api") {
  return {
    ok: status >= 200 && status < 300,
    status,
    url,
    headers: new Headers({ "content-type": "application/json" }),
    json: async () => body,
  };
}

function installFetch(overrides = {}) {
  const calls = [];
  const fetchMock = vi.fn(async (input, init = {}) => {
    const parsed = new URL(String(input), window.location.origin);
    const method = init.method || "GET";
    const key = `${method} ${parsed.pathname}${parsed.search}`;
    const baseKey = `${method} ${parsed.pathname}`;
    calls.push({ key, method, url: parsed, init });
    let override = overrides[key] ?? overrides[baseKey];
    if (typeof override === "function") override = await override();
    if (override instanceof Error || typeof override === "string") throw override;
    if (override) {
      if (typeof override === "object" && "ok" in override) return override;
      return json(override.body ?? override, override.status ?? 200, parsed.href);
    }
    if (method === "POST" && parsed.pathname === "/api/admin/users") {
      return json({ restart_required: Boolean(overrides.restart) }, 200, parsed.href);
    }
    if (method === "DELETE" && parsed.pathname.startsWith("/api/admin/users/")) {
      return json({ restart_required: Boolean(overrides.restartDelete) }, 200, parsed.href);
    }
    if (method === "POST" && parsed.pathname === "/api/admin/trash/restore") {
      return json({ restored: 2 }, 200, parsed.href);
    }
    if (method === "DELETE" && parsed.pathname === "/api/admin/trash") {
      return json({ deleted: 5 }, 200, parsed.href);
    }
    if (method === "POST" && parsed.pathname.endsWith("/restore")) {
      return json({ restored: 1 }, 200, parsed.href);
    }
    if (method === "DELETE" && parsed.pathname.startsWith("/api/admin/trash/")) {
      return json({ deleted: 2 }, 200, parsed.href);
    }
    if (method === "DELETE" && parsed.pathname === "/api/admin/activity") {
      return json({ deleted: 3, older_than_days: 90 }, 200, parsed.href);
    }
    if (parsed.pathname === "/api/admin/users") {
      return json(
        {
          users: overrides.users ?? [alice, bob],
          default: overrides.default ?? { read: true, write: false, delete: false },
        },
        200,
        parsed.href,
      );
    }
    if (parsed.pathname === "/api/admin/metrics") {
      return json(
        overrides.metrics ?? {
          configured_users: 2,
          active_users: 1,
          activity_events: 6,
          active_window_minutes: 5,
          storage: { files: 2, bytes: 4096 },
          trash: { items: 3, bytes: 2048 },
          system: {
            healthy: true,
            version: "0.5.1",
            uptime_seconds: 90061,
            memory_rss_bytes: 128 * 1024 * 1024,
            memory_budget_bytes: 512 * 1024 * 1024,
            active_connections: 3,
            max_connections: 256,
          },
          volume: { total_bytes: 100 * 1024 ** 3, available_bytes: 60 * 1024 ** 3, root: "/data" },
        },
        200,
        parsed.href,
      );
    }
    if (parsed.pathname === "/api/admin/trash") {
      return json({ transactions: overrides.transactions ?? transactions }, 200, parsed.href);
    }
    if (parsed.pathname === "/api/admin/activity") {
      return json(
        {
          events: overrides.events ?? activityEvents,
          summary: {
            event_count: (overrides.events ?? activityEvents).length,
            active_users: 2,
            by_user: [{ username: "alice", event_count: 6 }],
          },
        },
        200,
        parsed.href,
      );
    }
    return json({ detail: `Unhandled ${key}` }, 500, parsed.href);
  });
  vi.stubGlobal("fetch", fetchMock);
  return { fetchMock, calls };
}

function setInputValue(input, value) {
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value").set.call(input, value);
  input.dispatchEvent(new Event("input", { bubbles: true }));
}

function buttons(root = document) {
  return [...root.querySelectorAll("button")];
}

function buttonByText(text, root = document) {
  return buttons(root).find((button) => button.textContent?.replace(/\s+/g, " ").trim() === text);
}

async function clickButton(text, root = document) {
  const button = buttonByText(text, root);
  if (!button) throw new Error(`No button named ${text}`);
  await act(async () => button.click());
}

function modal() {
  return document.querySelector(".mantine-Modal-content");
}

async function waitForModal() {
  await vi.waitFor(() => expect(modal()).not.toBeNull());
  return modal();
}

async function mount(tab = "", options = {}) {
  vi.resetModules();
  window.history.replaceState(null, "", tab ? `?tab=${tab}` : "/admin");
  if (options.idle === null) delete document.body.dataset.authIdleTimeout;
  else document.body.dataset.authIdleTimeout = String(options.idle ?? 0);
  window.matchMedia = (query) => ({
    matches: options.mobile
      ? query.includes("max-width") || query.includes("pointer: coarse")
      : query.includes("min-width"),
    addEventListener() {},
    removeEventListener() {},
  });
  window.__xwingAdminRoot?.unmount();
  window.__xwingAdminRoot = undefined;
  document.body.innerHTML = `
    <div id="admin-root"></div>
    <div id="auth-overlay" hidden>
      <h2 id="auth-overlay-title"></h2>
      <p id="auth-overlay-message"></p>
      <button id="auth-overlay-action"></button>
    </div>
    <script id="admin-bootstrap" type="application/json">{"user":"admin","ldapConfigured":false}</script>
  `;
  const fetchHarness = installFetch(options.overrides ?? {});
  const { notifications } =
    await import("../../frontend/node_modules/@mantine/notifications/esm/index.mjs");
  notifications.clean();
  await act(async () => {
    await import("../../frontend/src/admin.tsx?admin-coverage");
  });
  if (!options.fatal) {
    await vi.waitFor(() => expect(document.querySelector("#admin-view")).not.toBeNull());
  }
  return fetchHarness;
}

beforeEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  globalThis.IS_REACT_ACT_ENVIRONMENT = true;
  globalThis.ResizeObserver = class {
    observe() {}
    unobserve() {}
    disconnect() {}
  };
  globalThis.IntersectionObserver = class {
    observe() {}
    unobserve() {}
    disconnect() {}
  };
  globalThis.requestAnimationFrame = (callback) => setTimeout(() => callback(Date.now()), 0);
  globalThis.cancelAnimationFrame = (handle) => clearTimeout(handle);
  const storage = makeStorage();
  vi.stubGlobal("localStorage", storage);
  Object.defineProperty(window, "localStorage", { configurable: true, value: storage });
});

afterEach(() => {
  window.__xwingAdminRoot?.unmount();
  window.__xwingAdminRoot = undefined;
  document.body.innerHTML = "";
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

function makeStorage() {
  const data = new Map();
  return {
    getItem: (key) => (data.has(String(key)) ? data.get(String(key)) : null),
    setItem: (key, value) => data.set(String(key), String(value)),
    removeItem: (key) => data.delete(String(key)),
    clear: () => data.clear(),
    key: (index) => [...data.keys()][index] ?? null,
    get length() {
      return data.size;
    },
  };
}

describe("admin coverage edges", () => {
  it("defaults to the overview without a tab query and renders KPI/health/volume cards", async () => {
    await mount("");

    await vi.waitFor(() => expect(document.querySelectorAll(".metric-card")).toHaveLength(4));
    expect(document.body.textContent).toContain("Configured users");
    expect(document.body.textContent).toContain("Healthy");
    expect(document.body.textContent).toContain("v0.5.1");
    expect(document.body.textContent).toContain("Up 1d 1h");
    expect(document.body.textContent).toContain("Memory: 128.0 MB / 512.0 MB (25%)");
    expect(document.body.textContent).toContain("Connections: 3 / 256 (HTTP + WebDAV)");
    expect(document.body.textContent).toContain("Volume Allocation (100.0 GB)");
    expect(document.body.textContent).toContain("60.0 GB available on /data");
    expect(document.querySelector('[role="tab"][aria-selected="true"]').textContent).toBe(
      "Overview",
    );
  });

  it("uses the X-wing storage fallback when volume capacity is unavailable", async () => {
    await mount("overview", {
      overrides: {
        metrics: {
          configured_users: 2,
          active_users: 1,
          activity_events: 6,
          active_window_minutes: 5,
          storage: { files: 2, bytes: 4096 },
          trash: { items: 3, bytes: 2048 },
          volume: { total_bytes: 0, available_bytes: 0, root: "/data" },
        },
      },
    });

    await vi.waitFor(() => expect(document.querySelectorAll(".metric-card")).toHaveLength(4));
    expect(document.body.textContent).not.toContain("available on /data");
    expect(document.body.textContent).toContain("in X-wing storage");
  });

  it("shows a skeleton while overview metrics are pending, then replaces it", async () => {
    let release;
    const gate = new Promise((resolve) => {
      release = resolve;
    });
    const { fetchMock } = await mount("overview", {
      overrides: {
        "GET /api/admin/metrics": async () => {
          await gate;
          return json({
            configured_users: 4,
            active_users: 2,
            activity_events: 9,
            active_window_minutes: 5,
            storage: { files: 3, bytes: 10 },
            trash: { items: 1, bytes: 2 },
          });
        },
      },
    });
    expect(document.querySelector('[aria-busy="true"]')).not.toBeNull();
    await act(async () => release());
    await vi.waitFor(() => expect(document.querySelectorAll(".metric-card")).toHaveLength(4));
    expect(fetchMock).toHaveBeenCalled();
    expect(document.body.textContent).toContain("Configured users");
  });

  it("visibly marks granted permissions in directory rows and the defaults footer", async () => {
    await mount("users");
    await vi.waitFor(() =>
      expect(document.querySelectorAll(".xw-pill[aria-label]").length).toBeGreaterThan(0),
    );

    const pills = [...document.querySelectorAll(".xw-pill[aria-label]")];
    expect(
      pills.find((pill) => pill.getAttribute("aria-label") === "Read: granted")?.textContent,
    ).toBe("✓ Read");
    expect(
      pills.find((pill) => pill.getAttribute("aria-label") === "Write: revoked")?.textContent,
    ).toBe("Write");

    const footer = document.querySelector(".xw-table-card-foot");
    expect(footer.querySelector('[aria-label="Read: granted"]')?.textContent).toBe("✓ Read");
    expect(footer.querySelector('[aria-label="Write: revoked"]')?.textContent).toBe("Write");
  });

  it("edits, validates, saves, clears and removes users with inline errors", async () => {
    const { fetchMock, calls } = await mount("users");
    await vi.waitFor(() => expect(document.querySelector("#user-form")).not.toBeNull());

    const edit = buttonByText("Edit");
    await act(async () => edit.click());
    expect(document.querySelector("#user-form").getAttribute("aria-label")).toBe(
      "Edit user: alice",
    );
    expect(document.getElementById("username").value).toBe("alice");

    await clickButton("Clear");
    expect(document.getElementById("username").value).toBe("");

    await act(async () => setInputValue(document.getElementById("username"), "   "));
    await act(async () => {
      document
        .getElementById("user-form")
        .dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    });
    await vi.waitFor(() =>
      expect(document.querySelector("#user-form-error").textContent).toBe("Enter a username."),
    );
    expect(document.getElementById("username").getAttribute("aria-invalid")).toBe("true");
    expect(document.activeElement).toBe(document.getElementById("username"));

    await act(async () => setInputValue(document.getElementById("username"), "alice/bob"));
    await act(async () => {
      document
        .getElementById("user-form")
        .dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    });
    await vi.waitFor(() =>
      expect(document.querySelector("#user-form-error").textContent).toBe(
        "A username cannot contain a slash.",
      ),
    );

    await act(async () => setInputValue(document.getElementById("username"), "carol"));
    await clickButton("Save user");
    await vi.waitFor(() =>
      expect(calls.some((call) => call.key === "POST /api/admin/users")).toBe(true),
    );
    await vi.waitFor(() => expect(document.getElementById("username").value).toBe(""));
    expect(document.querySelector(".xw-toast").textContent).toContain("Saved carol");
    expect(document.querySelector("#user-form-error")).toBeNull();
    expect(fetchMock).toHaveBeenCalled();

    const remove = buttons().find((button) => button.textContent.trim() === "Remove");
    await act(async () => remove.click());
    const dialog = await waitForModal();
    expect(dialog.getAttribute("role")).toBe("alertdialog");
    expect(dialog.textContent).toContain("Remove alice?");
    await vi.waitFor(() =>
      expect(dialog.querySelector("button[data-autofocus]").textContent).toBe("Cancel"),
    );
    await clickButton("Remove user", dialog);
    await vi.waitFor(() =>
      expect(calls.some((call) => call.key === "DELETE /api/admin/users/alice")).toBe(true),
    );
  });

  it("reports save failures inline and restart-required success as a toast", async () => {
    const { fetchMock } = await mount("users", {
      overrides: {
        "POST /api/admin/users": { status: 400, body: { detail: "Invalid username" } },
      },
    });
    await vi.waitFor(() => expect(document.querySelector("#user-form")).not.toBeNull());
    await act(async () => setInputValue(document.getElementById("username"), "zed"));
    await clickButton("Save user");
    await vi.waitFor(() =>
      expect(document.querySelector("#user-form-error").textContent).toBe("Invalid username"),
    );
    await act(async () => setInputValue(document.getElementById("username"), "z"));
    await vi.waitFor(() => expect(document.querySelector("#user-form-error")).toBeNull());

    await vi.waitFor(() => expect(document.body.textContent).toContain("Directory (users.yaml)"));
    await act(async () => setInputValue(document.getElementById("username"), "z2"));
    fetchMock.mockImplementationOnce(async (input) =>
      json({ restart_required: true }, 200, String(input)),
    );
    await clickButton("Save user");
    await vi.waitFor(() =>
      expect(document.querySelector(".xw-toast").textContent).toContain(
        "Restart X-wing to apply LDAP access changes.",
      ),
    );
  });

  it("supports trash selection, row restore, delete permanently, restore selected and empty trash", async () => {
    const { calls } = await mount("trash");
    await vi.waitFor(() =>
      expect(
        document.querySelectorAll('input[aria-label^="Select trash transaction for"]'),
      ).toHaveLength(2),
    );
    expect(document.body.textContent).toContain("Recoverable Trash (3 items)");
    expect(
      buttons().find((button) => button.textContent.trim().startsWith("Restore selected")).disabled,
    ).toBe(true);

    const firstSelection = document.querySelector(
      'input[aria-label^="Select trash transaction for /one.txt"]',
    );
    await act(async () => firstSelection.click());
    await vi.waitFor(() => expect(buttonByText("Restore selected (1)")).toBeTruthy());

    const rowRestore = buttons().find(
      (button) =>
        button.textContent.trim() === "Restore" && !button.closest(".mantine-Modal-content"),
    );
    await act(async () => rowRestore.click());
    await vi.waitFor(() =>
      expect(calls.some((call) => call.key === "POST /api/admin/trash/tx-one/restore")).toBe(true),
    );

    await clickButton("Restore selected (1)");
    let dialog = await waitForModal();
    expect(dialog.textContent).toContain("Restore 1 selected transaction?");
    await clickButton("Restore selected", dialog);
    await vi.waitFor(() =>
      expect(calls.some((call) => call.key === "POST /api/admin/trash/restore")).toBe(true),
    );

    const menuButton = document.querySelector(
      'button[aria-label="Actions for trash deleted by alice"]',
    );
    await act(async () => menuButton.click());
    const menuItem = await vi.waitFor(() => {
      const item = [...document.querySelectorAll('[role="menuitem"]')].find((node) =>
        node.textContent.includes("Delete permanently"),
      );
      expect(item).toBeTruthy();
      return item;
    });
    await act(async () => menuItem.click());
    dialog = await waitForModal();
    expect(dialog.textContent).toContain("Delete trash permanently?");
    await clickButton("Delete permanently", dialog);
    await vi.waitFor(() =>
      expect(calls.some((call) => call.key === "DELETE /api/admin/trash/tx-one")).toBe(true),
    );

    await clickButton("Empty trash");
    dialog = await waitForModal();
    expect(dialog.textContent).toContain("Empty trash permanently?");
    await clickButton("Empty trash", dialog);
    await vi.waitFor(() =>
      expect(calls.some((call) => call.key === "DELETE /api/admin/trash")).toBe(true),
    );
  });

  it("renders an empty trash state", async () => {
    await mount("trash", { overrides: { transactions: [] } });
    await vi.waitFor(() => expect(document.body.textContent).toContain("Trash is empty"));
    expect(buttonByText("Empty trash").disabled).toBe(true);
  });

  it("exposes activity details shapes, unknown method labels and status chips", async () => {
    await mount("activity");
    await vi.waitFor(() => expect(document.querySelectorAll(".xw-action-chip")).toHaveLength(4));
    expect(
      [...document.querySelectorAll(".xw-action-chip")].map((chip) => chip.textContent),
    ).toEqual(["Uploaded", "Saved user", "Moved selected items to trash", "custom thing"]);
    expect(document.body.textContent).toContain("200 · 1ms · 2.0 KB");
    expect(document.body.textContent).toContain("404 · 1ms");
    const detailButtons = [...document.querySelectorAll('button[aria-label^="Show 2 paths for"]')];
    expect(detailButtons).toHaveLength(1);
    await act(async () => detailButtons[0].click());
    await vi.waitFor(() => expect(document.body.textContent).toContain("/b.txt"));
    expect(document.body.textContent).toContain("/a.txt");
  });

  it("submits activity filters and keeps the values after the refetch", async () => {
    const { fetchMock } = await mount("activity");
    await vi.waitFor(() => expect(document.getElementById("activity-filter")).not.toBeNull());
    await act(async () => {
      setInputValue(document.getElementById("activity-user"), "alice");
      setInputValue(document.getElementById("activity-since"), "2026-08-01");
    });
    await act(async () => {
      document
        .getElementById("activity-filter")
        .dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    });
    await vi.waitFor(() => {
      const request = fetchMock.mock.calls
        .map(([input]) => new URL(String(input), window.location.origin))
        .find(
          (url) =>
            url.pathname === "/api/admin/activity" && url.searchParams.get("username") === "alice",
        );
      expect(request).toBeTruthy();
      expect(request.searchParams.get("since")).toBe("2026-08-01T00:00:00+00:00");
      expect(request.searchParams.get("scope")).toBe("file");
    });
    expect(document.getElementById("activity-user").value).toBe("alice");
    expect(document.getElementById("activity-since").value).toBe("2026-08-01");
  });

  it("opens the purge AlertDialog, cancels with Escape and purges on confirm", async () => {
    const { calls } = await mount("activity");
    await vi.waitFor(() => expect(buttonByText("Purge history")).toBeTruthy());
    await clickButton("Purge history");
    let dialog = await waitForModal();
    await vi.waitFor(() => expect(dialog.getAttribute("role")).toBe("alertdialog"));
    expect(document.activeElement?.textContent?.trim()).toBe("Cancel");
    expect(document.getElementById("audit-retention").getAttribute("aria-describedby")).toBe(
      "audit-retention-unit",
    );
    await act(async () => {
      document.dispatchEvent(
        new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }),
      );
    });
    await vi.waitFor(() => expect(modal()).toBeNull());
    expect(calls.some((call) => call.method === "DELETE")).toBe(false);

    await clickButton("Purge history");
    dialog = await waitForModal();
    await clickButton("Purge history", dialog);
    await vi.waitFor(() =>
      expect(
        calls.some((call) => call.key === "DELETE /api/admin/activity?older_than_days=90"),
      ).toBe(true),
    );
    await vi.waitFor(() =>
      expect(document.querySelector(".xw-toast").textContent).toContain("Purged 3 audit events."),
    );
  });

  it("validates the purge retention value before sending a request", async () => {
    const { calls } = await mount("activity");
    await vi.waitFor(() => expect(buttonByText("Purge history")).toBeTruthy());
    await clickButton("Purge history");
    const dialog = await waitForModal();
    const input = document.getElementById("audit-retention");
    await act(async () => setInputValue(input, ""));
    await clickButton("Purge history", dialog);
    await vi.waitFor(() =>
      expect(dialog.textContent).toContain("Enter a whole number of days between 1 and 36500."),
    );
    expect(calls.some((call) => call.method === "DELETE")).toBe(false);
  });

  it("navigates tabs through history and responds to popstate", async () => {
    await mount("overview");
    await vi.waitFor(() => expect(document.querySelectorAll(".metric-card")).toHaveLength(4));
    const usersTab = [...document.querySelectorAll('[role="tab"]')].find(
      (tab) => tab.textContent === "Users",
    );
    await act(async () => usersTab.click());
    await vi.waitFor(() => expect(window.location.search).toBe("?tab=users"));
    await vi.waitFor(() => expect(document.querySelector("#user-form")).not.toBeNull());

    await act(async () => {
      window.history.replaceState(null, "", "?tab=activity");
      window.dispatchEvent(new PopStateEvent("popstate"));
    });
    await vi.waitFor(() =>
      expect(document.querySelector('[role="tab"][aria-selected="true"]').textContent).toBe(
        "Activity",
      ),
    );
  });

  it("cycles the theme toggle and persists it under the shared storage key", async () => {
    window.localStorage.setItem("xwing-color-scheme", "dark");
    await mount("overview");
    const toggle = document.querySelector('button[aria-label^="Theme:"]');
    expect(toggle).not.toBeNull();
    await act(async () => toggle.click());
    await vi.waitFor(() => expect(window.localStorage.getItem("xwing-color-scheme")).toBe("auto"));
    await act(async () => toggle.click());
    await vi.waitFor(() => expect(window.localStorage.getItem("xwing-color-scheme")).toBe("light"));
    await act(async () => toggle.click());
    await vi.waitFor(() => expect(window.localStorage.getItem("xwing-color-scheme")).toBe("dark"));
  });

  it("renders fatal initial errors and reports background refresh failures as toasts", async () => {
    await mount("overview", {
      fatal: true,
      overrides: {
        "GET /api/admin/metrics": { status: 500, body: { detail: "metrics exploded" } },
      },
    });
    await vi.waitFor(() => expect(document.querySelector(".admin-fatal")).not.toBeNull(), {
      timeout: 4000,
    });
    expect(document.body.textContent).toContain("Admin console unavailable");
    expect(document.body.textContent).toContain("metrics exploded");
    expect(document.querySelector('a[href="/"]').textContent).toContain("Return to files");

    window.__xwingAdminRoot?.unmount();
    let failNext = false;
    await mount("activity", {
      overrides: {
        "GET /api/admin/activity": async () => {
          if (failNext) return json({ detail: "refresh broke" }, 500);
          return json({
            events: activityEvents,
            summary: { event_count: 4, active_users: 1, by_user: [] },
          });
        },
      },
    });
    await vi.waitFor(() => expect(buttonByText("Refresh")).toBeTruthy());
    failNext = true;
    await clickButton("Refresh");
    await vi.waitFor(
      () => expect(document.querySelector(".xw-toast")?.textContent).toContain("refresh broke"),
      { timeout: 5000 },
    );
  });

  it("announces the loaded view and exposes the active tab with aria-selected", async () => {
    await mount("activity");
    await vi.waitFor(() =>
      expect(document.querySelector("#admin-status").textContent).toBe(
        "Activity loaded: 4 events.",
      ),
    );
    expect(document.querySelector('[role="tab"][aria-selected="true"]').textContent).toBe(
      "Activity",
    );
    expect(document.querySelectorAll('[role="tab"]')).toHaveLength(4);
  });

  it("does nothing without the admin bootstrap markup", async () => {
    vi.resetModules();
    document.body.innerHTML = "";
    window.__xwingAdminRoot?.unmount();
    window.__xwingAdminRoot = undefined;
    await import("../../frontend/src/admin.tsx?admin-no-boot");
    expect(document.getElementById("admin-root")).toBeNull();
  });
});
