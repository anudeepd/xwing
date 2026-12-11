import { beforeEach, describe, expect, it, vi } from "vitest";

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

function json(body, status = 200, url = "") {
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
    const path = new URL(String(input), window.location.origin).pathname;
    const search = new URL(String(input), window.location.origin).search;
    const method = init.method || "GET";
    const key = `${method} ${path}${search}`;
    calls.push(key);
    let override = overrides[key] ?? overrides[`${method} ${path}`];
    if (typeof override === "function") override = override();
    if (override instanceof Promise) override = await override;
    if (override) {
      if (override instanceof Error || typeof override === "string") throw override;
      if (typeof override === "object" && "ok" in override) return override;
      return json(override.body ?? override, override.status ?? 200, `${window.location.origin}${path}`);
    }
    if (method === "POST" && path === "/api/admin/users") return json({ restart_required: false });
    if (method === "DELETE" && path.startsWith("/api/admin/users/")) return json({ restart_required: true });
    if (method === "POST" && path === "/api/admin/trash/restore") return json({ restored: 2 });
    if (method === "DELETE" && path === "/api/admin/trash") return json({ deleted: 5 });
    if (method === "POST" && path.endsWith("/restore")) return json({ restored: 1 });
    if (method === "DELETE" && path.startsWith("/api/admin/trash/")) return json({ deleted: 2 });
    if (method === "DELETE" && path === "/api/admin/activity") return json({ deleted: 3, older_than_days: 90 });
    if (path === "/api/admin/users") return json({ users: [alice, bob], default: { read: true, write: false, delete: false } });
    if (path === "/api/admin/metrics") {
      return json({
        configured_users: 2,
        active_users: 1,
        activity_events: 6,
        active_window_minutes: 5,
        storage: { files: 2, bytes: 36 },
        trash: { items: 3, bytes: 36 },
      });
    }
    if (path === "/api/admin/trash") return json({ transactions });
    if (path === "/api/admin/activity") {
      return json({
        events: activityEvents,
        summary: { event_count: activityEvents.length, active_users: 2, by_user: [{ username: "alice", event_count: 6 }] },
      });
    }
    return json({ detail: `Unhandled ${key}` }, 500, `${window.location.origin}${path}`);
  });
  vi.stubGlobal("fetch", fetchMock);
  return calls;
}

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
    method: "admin_audit_purge",
    path: "/api/admin/activity",
    details: JSON.stringify({ older_than_days: 30 }),
    status_code: 200,
    duration_ms: 1,
  },
  {
    occurred_at: "2026-08-01T12:03:00+00:00",
    username: "alice",
    method: "move",
    path: "/moved.txt",
    details: JSON.stringify({}),
    status_code: 200,
    duration_ms: 1,
  },
  {
    occurred_at: "2026-08-01T12:02:00+00:00",
    username: "alice",
    method: "delete",
    path: "/deleted.txt",
    details: "{not-json",
    status_code: 500,
    duration_ms: 1,
  },
  {
    occurred_at: "2026-08-01T12:01:00+00:00",
    username: "alice",
    method: "restore",
    path: "/restore",
    details: JSON.stringify({ count: 2 }),
    status_code: 200,
    duration_ms: 1,
  },
];

function mount(tab = "overview", { ldapConfigured = false, overrides = {}, idle = 0, reduced = true } = {}) {
  vi.resetModules();
  window.history.replaceState(null, "", tab === null ? "/" : `?tab=${tab}`);
  if (idle === null) delete document.body.dataset.authIdleTimeout;
  else document.body.dataset.authIdleTimeout = String(idle);
  window.matchMedia = () => ({ matches: reduced, addEventListener() {}, removeEventListener() {} });
  window.__xwingAdminRoot?.unmount();
  window.__xwingAdminRoot = undefined;
  document.body.innerHTML = `
    <div id="admin-root"></div>
    <div id="auth-overlay" hidden>
      <h2 id="auth-overlay-title"></h2>
      <p id="auth-overlay-message"></p>
      <button id="auth-overlay-action"></button>
    </div>
    <form id="logout-form"></form>
    <script id="admin-bootstrap" type="application/json">${JSON.stringify({ user: "admin", ldapConfigured })}</script>
  `;
  const calls = installFetch(overrides);
  return import("../../frontend/src/admin.tsx?admin-coverage").then(async () => {
    await vi.waitFor(() => expect(document.querySelector("#admin-view, .admin-fatal")).not.toBeNull());
    return calls;
  });
}

function submit(form) {
  form.dispatchEvent(new Event("submit", { cancelable: true, bubbles: true }));
}

function setInputValue(input, value) {
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value").set.call(input, value);
  input.dispatchEvent(new Event("input", { bubbles: true }));
}

function click(element) {
  element.click();
}

function key(target, value) {
  target.dispatchEvent(
    new KeyboardEvent("keydown", {
      key: value,
      bubbles: true,
      cancelable: true,
    }),
  );
}

async function confirmDialog(label = "") {
  await vi.waitFor(() => expect(document.querySelector(".modal"), label).not.toBeNull());
  return document.querySelector(".modal");
}

beforeEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

describe("admin coverage edges", () => {
  it("defaults to the overview without a tab query", async () => {
    await mount("");

    await vi.waitFor(() =>
      expect(document.querySelector(".metric-card")).not.toBeNull(),
    );
  });

  it("renders an empty trash and refreshes a selected trash set", async () => {
    await mount("trash", {
      overrides: { "GET /api/admin/trash": { transactions: [] } },
    });
    await vi.waitFor(() =>
      expect(document.body.textContent).toContain("Trash is empty"),
    );

    await mount("trash");
    await vi.waitFor(() =>
      expect(document.querySelectorAll("[data-select-trash]")).toHaveLength(2),
    );
    click(document.querySelector('[data-select-trash="tx-one"]'));
    await vi.waitFor(() =>
      expect(document.querySelector("#restore-selected-trash")?.textContent).toContain(
        "(1)",
      ),
    );
    click(
      [...document.querySelectorAll(".trash-card-actions button")].find(
        button => button.textContent === "Refresh",
      ),
    );
    await new Promise(resolve => setTimeout(resolve, 10));
    await vi.waitFor(() =>
      expect(document.querySelectorAll("[data-select-trash]")).toHaveLength(2),
    );
  });

  it("cancels a purge and dismisses a confirmation with Escape", async () => {
    await mount("activity");
    await vi.waitFor(() =>
      expect(document.querySelector("#audit-purge-form")).not.toBeNull(),
    );
    submit(document.querySelector("#audit-purge-form"));
    click((await confirmDialog("purge cancel")).querySelector("button"));
    await vi.waitFor(() => expect(document.querySelector(".modal")).toBeNull());

    await mount("users");
    await vi.waitFor(() =>
      expect(document.querySelector("#user-form")).not.toBeNull(),
    );
    click(document.querySelector('[aria-label="Remove user bob"]'));
    key(await confirmDialog("escape close"), "Escape");
    await vi.waitFor(() => expect(document.querySelector(".modal")).toBeNull());
  });

  it("clears a user form error when the draft changes", async () => {
    await mount("users", {
      overrides: { "POST /api/admin/users": "offline" },
    });
    await vi.waitFor(() =>
      expect(document.querySelector("#user-form")).not.toBeNull(),
    );
    document.querySelector("#username").value = "carol";
    submit(document.querySelector("#user-form"));
    await vi.waitFor(() =>
      expect(document.querySelector("#user-form-error")?.textContent).toContain(
        "could not be saved",
      ),
    );

    const username = document.querySelector("#username");
    username.value = "dana";
    username.dispatchEvent(new Event("input", { bubbles: true }));
    await vi.waitFor(() =>
      expect(document.querySelector("#user-form-error")?.textContent).toBe(""),
    );
  });

  it("clears a successful toast after its timer", async () => {
    await mount("trash");
    await vi.waitFor(() =>
      expect(document.querySelectorAll("[data-select-trash]")).toHaveLength(2),
    );
    const timers = [];
    const spy = vi.spyOn(window, "setTimeout").mockImplementation((callback, delay) => {
      timers.push({ callback, delay });
      return timers.length;
    });
    click(document.querySelector('[aria-label^="Restore deleted items by "]'));
    await vi.waitFor(() =>
      expect(document.querySelector(".toast")?.textContent).toContain("restored"),
    );
    const successTimer = timers.find(timer => timer.delay === 5200);
    expect(successTimer).toBeDefined();
    successTimer.callback();
    spy.mockRestore();
    await vi.waitFor(() => expect(document.querySelector(".toast")).toBeNull());
  });

  it("explains every activity detail shape", async () => {
    await mount("activity");
    await vi.waitFor(() => expect(document.querySelectorAll(".activity-action")).toHaveLength(6));
    const rows = [...document.querySelectorAll(".activity-action")];
    expect(rows.map(row => row.textContent)).toEqual([
      "Uploaded",
      "Saved user",
      "Purged audit history",
      "Moved",
      "Moved to trash",
      "Restored",
    ]);
    expect(document.querySelector(".activity-table")?.textContent).toContain("2.0 KB");
    expect(document.querySelector(".activity-table")?.textContent).toContain("carol");
    expect(document.querySelector(".activity-table")?.textContent).toContain("Older than 30 days");
    expect(document.querySelector(".activity-table")?.textContent).toContain("2 items");
  });

  it("edits, clears and removes users", async () => {
    await mount("users");
    await vi.waitFor(() => expect(document.querySelector("#user-form")).not.toBeNull());

    click(document.querySelector('[aria-label="Edit user alice"]'));
    await vi.waitFor(() => expect(document.querySelector("#user-form-title")?.textContent).toBe("Edit alice"));
    expect(document.querySelector("#username").value).toBe("alice");
    expect(document.querySelector('[name="original-username"]').value).toBe("alice");
    expect(document.querySelector('[name="user-read"]').checked).toBe(true);

    click(document.querySelector("#clear-user"));
    await vi.waitFor(() => expect(document.querySelector("#user-form-title")?.textContent).toBe("Add or update user"));

    click(document.querySelector('[aria-label="Remove user bob"]'));
    click((await confirmDialog("restore cancel")).querySelector("button"));
    await vi.waitFor(() => expect(document.querySelector(".modal")).not.toBeNull());
    click(document.querySelector('[aria-label="Remove user bob"]'));
    submit(await confirmDialog("restore confirm"));
    await vi.waitFor(() => expect(document.querySelector(".toast")?.textContent).toContain("Restart X-wing"));
  });

  it("validates every username failure and uses missing permission fields as false", async () => {
    await mount("users");
    await vi.waitFor(() => expect(document.querySelector("#user-form")).not.toBeNull());
    const form = document.querySelector("#user-form");
    const username = document.querySelector("#username");
    const error = document.querySelector("#user-form-error");
    const cases = [
      ["*", "wildcard"],
      ["x".repeat(129), "128 characters"],
      ["bad\u0001name", "control characters"],
    ];
    for (const [value, expected] of cases) {
      username.value = value;
      submit(form);
      expect(error.textContent).toContain(expected);
    }

    username.value = "valid";
    document.querySelector('[name="user-write"]').remove();
    submit(form);
    await vi.waitFor(() => expect(document.querySelector(".toast")).not.toBeNull());
  });

  it("handles each trash action, cancel branches and bulk selection", async () => {
    await mount("trash");
    await vi.waitFor(() => expect(document.querySelectorAll("[data-select-trash]")).toHaveLength(2));

    click(document.querySelector('[data-select-trash="tx-one"]'));
    await vi.waitFor(() => expect(document.querySelector("#restore-selected-trash")?.textContent).toContain("(1)"));
    click(document.querySelector('[data-select-trash="tx-one"]'));
    await vi.waitFor(() => expect(document.querySelector("#restore-selected-trash")?.textContent).not.toContain("("));
    click(document.querySelector('[data-select-trash="tx-one"]'));
    await vi.waitFor(() => expect(document.querySelector("#restore-selected-trash")?.textContent).toContain("(1)"));
    click(document.querySelector("#select-all-trash"));
    await vi.waitFor(() => expect(document.querySelector("#restore-selected-trash")?.textContent).toContain("(2)"));
    click(document.querySelector("#select-all-trash"));
    await vi.waitFor(() => expect(document.querySelector("#restore-selected-trash")?.textContent).not.toContain("("));

    click(document.querySelector('[aria-label^="Restore deleted items by "]'));
    await vi.waitFor(() => expect(document.querySelector(".toast")?.textContent).toContain("restored"));

    click(document.querySelector('[aria-label^="Permanently delete items by "]'));
    click((await confirmDialog("delete cancel")).querySelector("button"));
    await vi.waitFor(() => expect(document.querySelector(".modal")).toBeNull());
    click(document.querySelector('[aria-label^="Permanently delete items by "]'));
    submit(await confirmDialog("delete confirm"));
    await vi.waitFor(() => expect(document.querySelector(".toast")?.textContent).toContain("permanently deleted"));

    click(document.querySelector('[data-select-trash="tx-one"]'));
    click(document.querySelector("#restore-selected-trash"));
    click((await confirmDialog("bulk restore cancel")).querySelector("button"));
    await vi.waitFor(() => expect(document.querySelector(".modal")).toBeNull());
    click(document.querySelector("#restore-selected-trash"));
    submit(await confirmDialog("bulk restore confirm"));
    await vi.waitFor(() => expect(document.querySelector(".toast")?.textContent).toContain("restored"));

    click(document.querySelector("#empty-trash"));
    click((await confirmDialog("empty cancel")).querySelector("button"));
    await vi.waitFor(() => expect(document.querySelector(".modal")).toBeNull());
    click(document.querySelector("#empty-trash"));
    submit(await confirmDialog("empty confirm"));
    await vi.waitFor(() => expect(document.querySelector(".toast")?.textContent).toContain("permanently deleted"));

    click(document.querySelector(".trash-card-actions button:last-child"));
    await vi.waitFor(() => expect(document.querySelector(".toast")).not.toBeNull());
  });

  it("reports failed user and trash actions", async () => {
    await mount("users", {
      overrides: {
        "DELETE /api/admin/users/bob": new Error("delete user failed"),
      },
    });
    await vi.waitFor(() => expect(document.querySelector("#user-form")).not.toBeNull());
    click(document.querySelector('[aria-label="Remove user bob"]'));
    submit(await confirmDialog("failed user delete"));
    await vi.waitFor(() => expect(document.querySelector(".toast")?.textContent).toContain("delete user failed"));

    await mount("trash", {
      overrides: {
        "POST /api/admin/trash/tx-one/restore": new Error("restore failed"),
        "DELETE /api/admin/trash/tx-one": new Error("delete failed"),
        "POST /api/admin/trash/restore": new Error("bulk restore failed"),
        "DELETE /api/admin/trash": new Error("empty failed"),
      },
    });
    await vi.waitFor(() => expect(document.querySelectorAll("[data-select-trash]")).toHaveLength(2));

    click(document.querySelector('[aria-label^="Restore deleted items by "]'));
    await vi.waitFor(() => expect(document.querySelector(".toast")?.textContent).toContain("restore failed"));
    click(document.querySelector('[aria-label^="Permanently delete items by "]'));
    submit(await confirmDialog("failed trash delete"));
    await vi.waitFor(() => expect(document.querySelector(".toast")?.textContent).toContain("delete failed"));

    click(document.querySelector('[data-select-trash="tx-one"]'));
    click(document.querySelector("#restore-selected-trash"));
    submit(await confirmDialog("failed bulk restore"));
    await vi.waitFor(() => expect(document.querySelector(".toast")?.textContent).toContain("bulk restore failed"));

    click(document.querySelector("#empty-trash"));
    submit(await confirmDialog("failed empty"));
    await vi.waitFor(() => expect(document.querySelector(".toast")?.textContent).toContain("empty failed"));
  });

  it("reports failed refreshes from each data loader", async () => {
    let userCalls = 0;
    let trashCalls = 0;
    let activityCalls = 0;
    await mount("overview", {
      overrides: {
        "GET /api/admin/users": () => {
          userCalls += 1;
          return userCalls > 1 ? new Error("users refresh failed") : undefined;
        },
        "GET /api/admin/trash": () => {
          trashCalls += 1;
          return trashCalls > 1 ? new Error("trash refresh failed") : undefined;
        },
        "GET /api/admin/activity": () => {
          activityCalls += 1;
          return activityCalls > 1 ? new Error("activity refresh failed") : undefined;
        },
      },
    });

    click([...document.querySelectorAll(".admin-tab")].find(node => node.textContent === "Users"));
    await vi.waitFor(() => expect(document.querySelector(".toast")?.textContent).toContain("users refresh failed"));
    click([...document.querySelectorAll(".admin-tab")].find(node => node.textContent === "Trash"));
    await vi.waitFor(() => expect(document.querySelector(".toast")?.textContent).toContain("trash refresh failed"));
    click([...document.querySelectorAll(".admin-tab")].find(node => node.textContent === "Activity"));
    await vi.waitFor(() => expect(document.querySelector(".toast")?.textContent).toContain("activity refresh failed"));
    click([...document.querySelectorAll(".admin-tab")].find(node => node.textContent === "Overview"));
    await vi.waitFor(() => expect(document.querySelector(".metric-card")).not.toBeNull());
  });

  it("submits and clears activity filters and purges from both form states", async () => {
    await mount("activity");
    await vi.waitFor(() => expect(document.querySelector("#activity-filter")).not.toBeNull());
    const form = document.querySelector("#activity-filter");
    const setInput = (selector, value) => {
      const input = form.querySelector(selector);
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value").set.call(input, value);
      input.dispatchEvent(new Event("input", { bubbles: true }));
    };
    setInput("#activity-user", "alice");
    setInput("#activity-since", "2026-08-01");
    form.querySelector("#activity-scope").value = "all";
    form.querySelector("#activity-scope").dispatchEvent(new Event("change", { bubbles: true }));
    submit(form);
    await vi.waitFor(() => expect(document.querySelector("#admin-status")?.textContent).toContain("Activity loaded"));

    const purge = document.querySelector("#audit-purge-form");
    purge.querySelector("#audit-retention").remove();
    submit(purge);
    submit(await confirmDialog());
    await vi.waitFor(() => expect(document.querySelector(".toast")?.textContent).toContain("Purged"));
  });

  it("navigates tabs, responds to history and closes the account menu", async () => {
    await mount("overview");
    const usersTab = [...document.querySelectorAll(".admin-tab")].find(node => node.textContent === "Users");
    click(usersTab);
    await vi.waitFor(() => expect(document.querySelector("#user-form")).not.toBeNull());
    click(usersTab);
    usersTab.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true, ctrlKey: true }));
    expect(usersTab.hasAttribute("aria-current")).toBe(true);
    click([...document.querySelectorAll(".admin-tab")].find(node => node.textContent === "Activity"));
    await vi.waitFor(() => expect(document.querySelector(".activity-table")).not.toBeNull());
    click([...document.querySelectorAll(".admin-tab")].find(node => node.textContent === "Trash"));
    await vi.waitFor(() => expect(document.querySelector(".trash-table")).not.toBeNull());

    window.history.replaceState(null, "", "?tab=users");
    window.dispatchEvent(new PopStateEvent("popstate"));
    await vi.waitFor(() => expect(document.querySelector("#user-form")).not.toBeNull());
    window.dispatchEvent(new PopStateEvent("popstate"));

    const account = document.querySelector(".account-trigger");
    click(account);
    await vi.waitFor(() => expect(document.querySelector("#account-menu")).not.toBeNull());
    document.body.dispatchEvent(new PointerEvent("pointerdown", { bubbles: true }));
    await vi.waitFor(() => expect(document.querySelector("#account-menu")).toBeNull());
    click(account);
    await vi.waitFor(() => expect(document.querySelector("#account-menu")).not.toBeNull());
    click(document.querySelector('#account-menu a[href="/"]'));
    document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
    await vi.waitFor(() => expect(document.querySelector("#account-menu")).toBeNull());
    expect(document.activeElement).toBe(account);
  });

  it("renders fatal errors and reports refresh failures", async () => {
    vi.stubGlobal("location", {
      ...window.location,
      assign: vi.fn(),
      href: window.location.href,
      pathname: window.location.pathname,
      search: window.location.search,
      hash: window.location.hash,
    });
    await mount("users", { overrides: { "GET /api/admin/users": new Error("Boom") } });
    expect(document.body.textContent).toContain("Admin console unavailable");
    expect(document.body.textContent).toContain("Boom");

    let metricsCalls = 0;
    await mount("overview", {
      overrides: {
        "GET /api/admin/metrics": () => {
          metricsCalls += 1;
          return metricsCalls > 1 ? new Error("Metrics down") : undefined;
        },
      },
    });
    click([...document.querySelectorAll(".admin-tab")].find(node => node.textContent === "Trash"));
    await vi.waitFor(() => expect(document.querySelector(".trash-table")).not.toBeNull());
    click([...document.querySelectorAll(".admin-tab")].find(node => node.textContent === "Overview"));
    await vi.waitFor(() => expect(document.querySelector(".toast")?.textContent).toContain("Metrics down"));
    click(document.querySelector('.toast button[aria-label="Dismiss"]'));
    await vi.waitFor(() => expect(document.querySelector(".toast")).toBeNull());

    click(document.querySelector(".brand"));
    document.querySelector(".brand").dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true, ctrlKey: true }));
  });

  it("renders every activity detail shape and an unknown method", async () => {
    const event = activityEvents[0];
    const events = [
      { ...event, method: "custom_action", details: "null" },
      { ...event, details: "[]" },
      { ...event, method: "admin_user_delete", details: JSON.stringify({ username: 42 }) },
      { ...event, method: "admin_audit_purge", details: JSON.stringify({ older_than_days: "soon" }) },
      { ...event, method: "copy", details: JSON.stringify({ count: 4, paths: ["/a", "/b", "/c", "/d"] }) },
      { ...event, method: "bulk_delete", details: JSON.stringify({ paths: ["/x", "/y"] }) },
      { ...event, method: "unknown_verb", details: "" },
    ];
    await mount("activity", {
      overrides: {
        "GET /api/admin/activity": {
          events,
          summary: { event_count: events.length, active_users: 1, by_user: [] },
        },
      },
    });
    await vi.waitFor(() => expect(document.querySelectorAll(".activity-action")).toHaveLength(7));
    const table = document.querySelector(".activity-table").textContent;
    expect(table).toContain("custom action");
    expect(table).toContain("unknown verb");
    expect(table).toContain("4 items: /a, /b, /c, +1 more");
    expect(table).toContain("/x, /y");
  });

  it("submits the activity filter with every field missing", async () => {
    await mount("activity");
    await vi.waitFor(() => expect(document.querySelector("#activity-filter")).not.toBeNull());
    const form = document.querySelector("#activity-filter");
    Object.defineProperty(form, "elements", { configurable: true, value: { namedItem: () => null } });
    submit(form);
    await vi.waitFor(() => expect(document.querySelector("#admin-status")?.textContent).toContain("Activity loaded"));
  });

  it("renders empty and unrestricted users with the LDAP help copy", async () => {
    await mount("users", {
      ldapConfigured: true,
      overrides: {
        "GET /api/admin/users": {
          users: [{ username: "nobody", permissions: { read: false, write: false, delete: false } }],
          default: null,
        },
      },
    });
    await vi.waitFor(() => expect(document.querySelector(".user-table")?.textContent).toContain("nobody"));
    expect(document.querySelector(".permission-badge.none")).not.toBeNull();
    expect(document.body.textContent).toContain("LDAPGate users are synchronized");

    await mount("users", {
      overrides: { "GET /api/admin/users": { users: [], default: null } },
    });
    await vi.waitFor(() => expect(document.querySelector(".empty-cell")?.textContent).toContain("No explicit users"));
  });

  it("paints the overview skeleton while metrics are pending", async () => {
    await mount("overview", { overrides: { "GET /api/admin/metrics": () => new Promise(() => {}) } });
    expect(document.querySelector(".loading-card")).not.toBeNull();
  });

  it("replaces the overview skeleton when metrics arrive", async () => {
    let release;
    const pending = new Promise(resolve => { release = resolve; });
    await mount("overview", { overrides: { "GET /api/admin/metrics": () => pending } });
    expect(document.querySelector(".loading-card")).not.toBeNull();
    release({
      configured_users: 1, active_users: 1, activity_events: 1,
      active_window_minutes: 5, storage: { files: 1, bytes: 1 }, trash: { items: 0, bytes: 0 },
    });
    await vi.waitFor(() => expect(document.querySelector(".metric-card")).not.toBeNull());
  });

  it("accepts an idle timeout and falls back from an unknown tab", async () => {
    await mount("not-a-tab", { idle: 5 });
    await vi.waitFor(() => expect(document.querySelector(".metric-card")).not.toBeNull());
    await mount("overview", { idle: null });
    await vi.waitFor(() => expect(document.querySelector(".metric-card")).not.toBeNull());
  });

  it("uses the server detail, then the status when the error body is not JSON", async () => {
    await mount("users", {
      overrides: { "GET /api/admin/users": { detail: "Broken users", status: 500 } },
    });
    expect(document.body.textContent).toContain("Broken users");

    await mount("users", {
      overrides: {
        "GET /api/admin/users": { ok: false, status: 500, json: async () => { throw new Error("no json"); } },
      },
    });
    expect(document.body.textContent).toContain("Request failed (500)");

    await mount("users", { overrides: { "GET /api/admin/users": "plain failure" } });
    expect(document.body.textContent).toContain("Request failed");
  });

  it("falls back to the status message when the detail is empty", async () => {
    await mount("users", {
      overrides: { "GET /api/admin/users": { status: 500, body: { detail: "" } } },
    });
    expect(document.body.textContent).toContain("Request failed (500)");
  });

  it("reports a non-error refresh failure", async () => {
    let calls = 0;
    await mount("overview", {
      overrides: {
        "GET /api/admin/metrics": () => {
          calls += 1;
          return calls === 1 ? undefined : "plain failure";
        },
      },
    });
    click([...document.querySelectorAll(".admin-tab")].find(node => node.textContent === "Trash"));
    await vi.waitFor(() => expect(document.querySelector(".trash-table")).not.toBeNull());
    click([...document.querySelectorAll(".admin-tab")].find(node => node.textContent === "Overview"));
    await vi.waitFor(() => expect(document.querySelector(".toast")?.textContent).toContain("Something went wrong"));
  });

  it("keeps the account menu for inside clicks and non-Escape keys", async () => {
    await mount("overview");
    const trigger = document.querySelector(".account-trigger");
    click(trigger);
    await vi.waitFor(() => expect(document.querySelector("#account-menu")).not.toBeNull());
    document.querySelector("#account-menu a").dispatchEvent(new PointerEvent("pointerdown", { bubbles: true }));
    document.dispatchEvent(new KeyboardEvent("keydown", { key: "a", bubbles: true }));
    expect(document.querySelector("#account-menu")).not.toBeNull();
    document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
    await vi.waitFor(() => expect(document.querySelector("#account-menu")).toBeNull());
  });

  it("guards repeated leaves and uses the reduced-motion handover", async () => {
    vi.stubGlobal("location", {
      ...window.location,
      assign: vi.fn(),
      href: window.location.href,
      pathname: window.location.pathname,
      search: window.location.search,
      hash: window.location.hash,
    });
    await mount("overview", { reduced: false });
    const brand = document.querySelector(".brand");
    click(brand);
    await new Promise(resolve => setTimeout(resolve, 20));
    click(document.querySelector(".brand"));
    await vi.waitFor(() => expect(location.assign).toHaveBeenCalledWith("/"));
    expect(location.assign).toHaveBeenCalledTimes(1);

    location.assign.mockClear();
    await mount("overview", { reduced: true });
    click(document.querySelector(".brand"));
    await vi.waitFor(() => expect(location.assign).toHaveBeenCalledTimes(1));
  });

  it("skips user edits when the form fields are absent", async () => {
    await mount("users");
    await vi.waitFor(() => expect(document.querySelector("#user-form")).not.toBeNull());
    const form = document.querySelector("#user-form");
    Object.defineProperty(form, "elements", { configurable: true, value: { namedItem: () => null } });
    click(document.querySelector('[aria-label="Edit user alice"]'));
    await vi.waitFor(() => expect(document.querySelector("#user-form-title").textContent).toBe("Edit alice"));

    submit(form);
    expect(document.querySelector("#user-form-error")?.textContent).toBe("");
  });

  it("reports restart-required saves and non-error save failures", async () => {
    await mount("users", {
      overrides: { "POST /api/admin/users": { restart_required: true } },
    });
    await vi.waitFor(() => expect(document.querySelector("#user-form")).not.toBeNull());
    document.querySelector("#username").value = "carol";
    submit(document.querySelector("#user-form"));
    await vi.waitFor(() => expect(document.querySelector(".toast")?.textContent).toContain("Restart X-wing"));

    await mount("users", { overrides: { "POST /api/admin/users": "offline" } });
    await vi.waitFor(() => expect(document.querySelector("#user-form")).not.toBeNull());
    document.querySelector("#username").value = "carol";
    submit(document.querySelector("#user-form"));
    await vi.waitFor(() => expect(document.querySelector("#user-form-error")?.textContent).toContain("could not be saved"));
  });

  it("reports a live user deletion", async () => {
    await mount("users", {
      overrides: { "DELETE /api/admin/users/bob": { restart_required: false } },
    });
    await vi.waitFor(() => expect(document.querySelector("#user-form")).not.toBeNull());
    click(document.querySelector('[aria-label="Remove user bob"]'));
    submit(await confirmDialog("live user delete"));
    await vi.waitFor(() => expect(document.querySelector(".toast")?.textContent).toContain("Access updated live"));
  });

  it("ignores a user form without a username field", async () => {
    await mount("users");
    await vi.waitFor(() => expect(document.querySelector("#user-form")).not.toBeNull());
    const form = document.querySelector("#user-form");
    Object.defineProperty(form, "elements", { configurable: true, value: { namedItem: () => null } });
    submit(form);
    expect(document.querySelector("#user-form-error")?.textContent).toBe("");
  });

  it("does nothing without admin bootstrap markup", async () => {
    vi.resetModules();
    window.__xwingAdminRoot?.unmount();
    window.__xwingAdminRoot = undefined;
    document.body.innerHTML = "";
    await import("../../frontend/src/admin.tsx?admin-missing-markup");
    expect(document.querySelector("#admin-view")).toBeNull();
    document.body.innerHTML = '<div id="admin-root"></div>';
    await import("../../frontend/src/admin.tsx?admin-missing-bootstrap");
    expect(document.querySelector("#admin-view")).toBeNull();
  });

  it("defaults to the overview when the tab query is absent", async () => {
    await mount(null);
    await vi.waitFor(() => expect(document.querySelector(".metric-card")).not.toBeNull());
  });

  it("reports zero when a trash mutation result carries no count", async () => {
    await mount("trash", {
      overrides: {
        "POST /api/admin/trash/tx-one/restore": {},
        "DELETE /api/admin/trash/tx-one": {},
        "POST /api/admin/trash/restore": {},
        "DELETE /api/admin/trash": {},
      },
    });
    await vi.waitFor(() => expect(document.querySelectorAll("[data-select-trash]")).toHaveLength(2));

    click(document.querySelector('[aria-label^="Restore deleted items by "]'));
    await vi.waitFor(() => expect(document.querySelector(".toast")?.textContent).toContain("0 items restored."));

    click(document.querySelector('[aria-label^="Permanently delete items by "]'));
    submit(await confirmDialog("countless delete"));
    await vi.waitFor(() =>
      expect(document.querySelector(".toast")?.textContent).toContain("0 trash items permanently deleted."),
    );

    click(document.querySelector('[data-select-trash="tx-one"]'));
    click(document.querySelector("#restore-selected-trash"));
    submit(await confirmDialog("countless bulk restore"));
    await vi.waitFor(() => expect(document.querySelector(".toast")?.textContent).toContain("0 items restored."));

    click(document.querySelector("#empty-trash"));
    submit(await confirmDialog("countless empty"));
    await vi.waitFor(() =>
      expect(document.querySelector(".toast")?.textContent).toContain("0 trash items permanently deleted."),
    );
  });

  it("reports zero when a purge result carries no count", async () => {
    await mount("activity", { overrides: { "DELETE /api/admin/activity": {} } });
    await vi.waitFor(() => expect(document.querySelector("#audit-purge-form")).not.toBeNull());
    submit(document.querySelector("#audit-purge-form"));
    submit(await confirmDialog("countless purge"));
    await vi.waitFor(() => expect(document.querySelector(".toast")?.textContent).toContain("Purged 0 audit events."));
  });

  it("rejects out-of-range purge days and clears the error while typing", async () => {
    await mount("activity");
    await vi.waitFor(() => expect(document.querySelector("#audit-purge-form")).not.toBeNull());
    const form = document.querySelector("#audit-purge-form");
    expect(form.noValidate).toBe(true);
    const retention = document.querySelector("#audit-retention");
    const error = document.querySelector("#audit-retention-error");

    setInputValue(retention, "0");
    submit(form);
    await vi.waitFor(() =>
      expect(error.textContent).toContain("Enter a whole number of days between 1 and 36,500."),
    );
    expect(document.activeElement).toBe(retention);
    expect(retention.getAttribute("aria-invalid")).toBe("true");
    expect(retention.getAttribute("aria-describedby")).toContain("audit-retention-error");

    setInputValue(retention, "36501");
    await vi.waitFor(() => expect(error.hidden).toBe(true));
    submit(form);
    await vi.waitFor(() => expect(error.hidden).toBe(false));

    setInputValue(retention, "1.5");
    submit(form);
    await vi.waitFor(() => expect(error.hidden).toBe(false));
    expect(error.textContent).toContain("whole number");

    setInputValue(retention, "");
    submit(form);
    await vi.waitFor(() => expect(error.hidden).toBe(false));

    setInputValue(retention, "90");
    submit(form);
    await vi.waitFor(() => expect(document.querySelector(".modal")).not.toBeNull());
    click(document.querySelector(".modal button"));
    await vi.waitFor(() => expect(document.querySelector(".modal")).toBeNull());
    expect(error.hidden).toBe(true);
  });

  it("falls back to the draft for each missing activity filter field", async () => {
    const cases = [
      {
        field: "#activity-user",
        type: ["#activity-user", "alice"],
        expected: "username=alice",
      },
      {
        field: "#activity-since",
        type: ["#activity-since", "2026-08-01"],
        expected: "since=2026-08-01",
      },
      {
        field: "#activity-scope",
        type: ["#activity-scope", "all"],
        expected: "scope=all",
      },
    ];
    for (const { field, type, expected } of cases) {
      const calls = await mount("activity");
      await vi.waitFor(() => expect(document.querySelector("#activity-filter")).not.toBeNull());
      const form = document.querySelector("#activity-filter");
      const input = form.querySelector(type[0]);
      if (type[0] === "#activity-scope") {
        input.value = type[1];
        input.dispatchEvent(new Event("change", { bubbles: true }));
      } else {
        setInputValue(input, type[1]);
      }
      input.remove();
      submit(form);
      await vi.waitFor(() =>
        expect(calls.some(call => call.includes("/api/admin/activity") && call.includes(expected))).toBe(true),
      );
      expect(field).toBe(type[0]);
    }
  });

  it("truncates the selection label for a transaction with many items", async () => {
    const items = [1, 2, 3, 4, 5].map(index => ({ path: `/file-${index}.txt`, kind: "file", size: 1 }));
    await mount("trash", {
      overrides: {
        "GET /api/admin/trash": {
          transactions: [{
            transaction_id: "tx-many",
            user: "alice",
            created: "2026-08-01T12:00:00+00:00",
            size: 5,
            items,
          }],
        },
      },
    });
    await vi.waitFor(() => expect(document.querySelector('[data-select-trash="tx-many"]')).not.toBeNull());
    const checkbox = document.querySelector('[data-select-trash="tx-many"]');
    expect(checkbox.getAttribute("aria-label")).toBe(
      "Select trash transaction for /file-1.txt, /file-2.txt, /file-3.txt, +2 more",
    );
  });

  it("prunes a selection whose transaction disappears on refresh", async () => {
    let calls = 0;
    await mount("trash", {
      overrides: {
        "GET /api/admin/trash": () => {
          calls += 1;
          return calls === 1
            ? { transactions }
            : { transactions: [transactions[1]] };
        },
      },
    });
    await vi.waitFor(() => expect(document.querySelector('[data-select-trash="tx-one"]')).not.toBeNull());
    click(document.querySelector('[data-select-trash="tx-one"]'));
    await vi.waitFor(() =>
      expect(document.querySelector("#restore-selected-trash")?.textContent).toContain("(1)"),
    );
    click([...document.querySelectorAll(".trash-card-actions button")].find(button => button.textContent === "Refresh"));
    await vi.waitFor(() => expect(document.querySelector('[data-select-trash="tx-one"]')).toBeNull());
    expect(document.querySelector("#restore-selected-trash")?.textContent).not.toContain("(");
  });

  it("ignores the admin account link on the admin surface", async () => {
    await mount("overview");
    click(document.querySelector(".account-trigger"));
    await vi.waitFor(() => expect(document.querySelector("#account-menu")).not.toBeNull());
    click(document.querySelector('#account-menu a[href="/admin"]'));
    expect(document.querySelector(".admin-heading")?.textContent).toContain("Workspace administration");
  });

  it("uses the handover entrance timing after an SPA arrival", async () => {
    window.sessionStorage.setItem("xw-handover", String(Date.now()));
    await mount("overview", { reduced: false });
    await vi.waitFor(() => expect(document.querySelector(".metric-card")).not.toBeNull());
  });

  it("tracks a renamed user as the tracked original after saving", async () => {
    await mount("users");
    await vi.waitFor(() => expect(document.querySelector("#user-form")).not.toBeNull());
    click(document.querySelector('[aria-label="Edit user alice"]'));
    await vi.waitFor(() => expect(document.querySelector("#user-form-title")?.textContent).toBe("Edit alice"));
    setInputValue(document.querySelector("#username"), "alice2");
    // Flip write in the DOM only: submit must sync it into the form state.
    document.querySelector('[name="user-write"]').checked = true;
    submit(document.querySelector("#user-form"));
    await vi.waitFor(() => expect(document.querySelector(".toast")?.textContent).toContain("Saved alice2."));
    expect(document.querySelector('[name="user-write"]').checked).toBe(true);
    expect(document.querySelector('[name="original-username"]').value).toBe("alice2");
    expect(document.querySelector("#user-form-title")?.textContent).toBe("Edit alice2");
  });

  it("clears a username error while typing and saves toggled permissions", async () => {
    await mount("users");
    await vi.waitFor(() => expect(document.querySelector("#user-form")).not.toBeNull());
    const username = document.querySelector("#username");
    const error = document.querySelector("#user-form-error");
    setInputValue(username, "*");
    submit(document.querySelector("#user-form"));
    await vi.waitFor(() => expect(error.textContent).toContain("wildcard"));

    setInputValue(username, "carol");
    await vi.waitFor(() => expect(error.textContent).toBe(""));

    const write = document.querySelector('[name="user-write"]');
    click(write);
    await vi.waitFor(() => expect(write.checked).toBe(true));

    submit(document.querySelector("#user-form"));
    await vi.waitFor(() => expect(document.querySelector(".toast")?.textContent).toContain("Saved carol."));
  });

  it("ignores a user form submit while a save is pending", async () => {
    let release;
    const pending = new Promise(resolve => { release = resolve; });
    const calls = await mount("users", {
      overrides: { "POST /api/admin/users": () => pending },
    });
    await vi.waitFor(() => expect(document.querySelector("#user-form")).not.toBeNull());
    setInputValue(document.querySelector("#username"), "carol");
    submit(document.querySelector("#user-form"));
    await vi.waitFor(() =>
      expect(calls.filter(call => call === "POST /api/admin/users")).toHaveLength(1),
    );
    await vi.waitFor(() =>
      expect(document.querySelector('#user-form button[type="submit"]').disabled).toBe(true),
    );
    submit(document.querySelector("#user-form"));
    await new Promise(resolve => setTimeout(resolve, 20));
    expect(calls.filter(call => call === "POST /api/admin/users")).toHaveLength(1);
    release({ restart_required: false });
    await vi.waitFor(() => expect(document.querySelector(".toast")?.textContent).toContain("Saved carol."));
  });

  it("keeps the previous activity rows and toasts when a new filter fails", async () => {
    let rejectFilter;
    let activityCalls = 0;
    await mount("activity", {
      overrides: {
        "GET /api/admin/activity": () => {
          activityCalls += 1;
          if (activityCalls === 1) return undefined;
          return new Promise((_resolve, reject) => { rejectFilter = reject; });
        },
      },
    });
    await vi.waitFor(() => expect(document.querySelectorAll(".activity-action")).toHaveLength(6));

    const form = document.querySelector("#activity-filter");
    setInputValue(form.querySelector("#activity-user"), "bob");
    submit(form);
    await vi.waitFor(() =>
      expect(document.querySelector("[data-previous-data='true']")).not.toBeNull(),
    );
    expect(document.querySelectorAll(".activity-action")).toHaveLength(6);
    // Busy tracks the in-flight request, not the previous-data marking.
    expect(document.querySelector("[data-previous-data='true']")?.getAttribute("aria-busy")).toBe("true");

    rejectFilter(new Error("filter exploded"));
    await vi.waitFor(() => expect(document.querySelector(".toast")?.textContent).toContain("filter exploded"));
    expect(document.querySelector(".admin-heading")?.textContent).toContain("Workspace administration");
    expect(document.querySelector("#activity-filter")).not.toBeNull();
    expect(document.querySelectorAll(".activity-action")).toHaveLength(6);
    expect(document.querySelector("[data-previous-data='true']")).not.toBeNull();
    expect(document.querySelector("[data-previous-data='true']")?.getAttribute("aria-busy")).toBeNull();
  });

  it("ignores a save completion for a draft the admin has moved past", async () => {
    let releaseSave;
    const pendingSave = new Promise(resolve => { releaseSave = resolve; });
    const calls = await mount("users", {
      overrides: { "POST /api/admin/users": () => pendingSave },
    });
    await vi.waitFor(() => expect(document.querySelector("#user-form")).not.toBeNull());
    click(document.querySelector('[aria-label="Edit user alice"]'));
    await vi.waitFor(() => expect(document.querySelector("#user-form-title")?.textContent).toBe("Edit alice"));
    setInputValue(document.querySelector("#username"), "alice2");
    submit(document.querySelector("#user-form"));
    await vi.waitFor(() => expect(calls.filter(call => call === "POST /api/admin/users")).toHaveLength(1));

    click(document.querySelector('[aria-label="Edit user bob"]'));
    await vi.waitFor(() => expect(document.querySelector("#user-form-title")?.textContent).toBe("Edit bob"));
    releaseSave({ restart_required: false });
    await vi.waitFor(() => expect(document.querySelector(".toast")?.textContent).toContain("Saved alice2."));
    await vi.waitFor(() => expect(document.querySelector("#user-form button[type='submit']").disabled).toBe(false));
    expect(document.querySelector('[name="original-username"]').value).toBe("bob");
    expect(document.querySelector("#user-form-title")?.textContent).toBe("Edit bob");

    let releaseSaveError;
    const pendingError = new Promise(resolve => { releaseSaveError = resolve; });
    await mount("users", {
      overrides: { "POST /api/admin/users": () => pendingError },
    });
    await vi.waitFor(() => expect(document.querySelector("#user-form")).not.toBeNull());
    click(document.querySelector('[aria-label="Edit user alice"]'));
    await vi.waitFor(() => expect(document.querySelector("#user-form-title")?.textContent).toBe("Edit alice"));
    setInputValue(document.querySelector("#username"), "alice2");
    submit(document.querySelector("#user-form"));
    await vi.waitFor(() => expect(document.querySelector("#user-form button[type='submit']").disabled).toBe(true));
    click(document.querySelector('[aria-label="Edit user bob"]'));
    await vi.waitFor(() => expect(document.querySelector("#user-form-title")?.textContent).toBe("Edit bob"));
    releaseSaveError({ status: 500, body: { detail: "save exploded" } });
    await vi.waitFor(() => expect(document.querySelector("#user-form button[type='submit']").disabled).toBe(false));
    await new Promise(resolve => setTimeout(resolve, 20));
    expect(document.querySelector("#user-form-error")?.textContent).toBe("");
    expect(document.querySelector("#username").value).toBe("bob");
  });

  it("owns a save completion by draft token, not by the username text", async () => {
    let releaseSave;
    const pendingSave = new Promise(resolve => { releaseSave = resolve; });
    const calls = await mount("users", {
      overrides: { "POST /api/admin/users": () => pendingSave },
    });
    await vi.waitFor(() => expect(document.querySelector("#user-form")).not.toBeNull());
    click(document.querySelector('[aria-label="Edit user alice"]'));
    await vi.waitFor(() => expect(document.querySelector("#user-form-title")?.textContent).toBe("Edit alice"));
    setInputValue(document.querySelector("#username"), "alicia");
    submit(document.querySelector("#user-form"));
    await vi.waitFor(() => expect(calls.filter(call => call === "POST /api/admin/users")).toHaveLength(1));

    // Same draft, text moved on while pending: the completion still belongs
    // to this draft and advances its tracked original to the saved name.
    setInputValue(document.querySelector("#username"), "alice2");
    releaseSave({ restart_required: false });
    await vi.waitFor(() => expect(document.querySelector("#user-form button[type='submit']").disabled).toBe(false));
    expect(document.querySelector('[name="original-username"]').value).toBe("alicia");
    expect(document.querySelector("#user-form-title")?.textContent).toBe("Edit alicia");

    // A later draft whose text happens to equal the pending destination is
    // a different draft: its original must not be rewritten to alicia.
    let releaseSecond;
    const pendingSecond = new Promise(resolve => { releaseSecond = resolve; });
    const secondCalls = await mount("users", {
      overrides: { "POST /api/admin/users": () => pendingSecond },
    });
    await vi.waitFor(() => expect(document.querySelector("#user-form")).not.toBeNull());
    click(document.querySelector('[aria-label="Edit user alice"]'));
    setInputValue(document.querySelector("#username"), "alicia");
    submit(document.querySelector("#user-form"));
    await vi.waitFor(() => expect(secondCalls.filter(call => call === "POST /api/admin/users")).toHaveLength(1));
    click(document.querySelector('[aria-label="Edit user bob"]'));
    await vi.waitFor(() => expect(document.querySelector("#user-form-title")?.textContent).toBe("Edit bob"));
    setInputValue(document.querySelector("#username"), "alicia");
    releaseSecond({ restart_required: false });
    await vi.waitFor(() => expect(document.querySelector("#user-form button[type='submit']").disabled).toBe(false));
    expect(document.querySelector('[name="original-username"]').value).toBe("bob");
    expect(document.querySelector("#user-form-title")?.textContent).toBe("Edit bob");
  });

  it("restores only the submitted trash selection and previews paths in confirmations", async () => {
    let releaseBatch;
    const pendingBatch = new Promise(resolve => { releaseBatch = resolve; });
    await mount("trash", {
      overrides: { "POST /api/admin/trash/restore": () => pendingBatch },
    });
    await vi.waitFor(() => expect(document.querySelectorAll("[data-select-trash]")).toHaveLength(2));

    const restoreTwo = [...document.querySelectorAll(".trash-row-actions button")]
      .find(button => button.getAttribute("aria-label")?.startsWith("Restore deleted items by bob"));
    expect(restoreTwo?.getAttribute("aria-label")).toContain("/two.txt");
    expect(restoreTwo?.getAttribute("aria-label")).toContain("/folder");

    const deleteOne = [...document.querySelectorAll(".trash-row-actions button")]
      .find(button => button.getAttribute("aria-label")?.startsWith("Permanently delete items by alice"));
    click(deleteOne);
    const dialog = await confirmDialog("delete preview");
    expect(dialog.textContent).toContain("/one.txt");
    click(dialog.querySelector("button"));
    await vi.waitFor(() => expect(document.querySelector(".modal")).toBeNull());

    click(document.querySelector('[data-select-trash="tx-one"]'));
    click(document.querySelector("#restore-selected-trash"));
    submit(await confirmDialog("surgical restore"));
    click(document.querySelector('[data-select-trash="tx-two"]'));
    await vi.waitFor(() =>
      expect(document.querySelector("#restore-selected-trash")?.textContent).toContain("(2)"),
    );
    releaseBatch({ restored: 1 });
    await vi.waitFor(() => expect(document.querySelector(".toast")?.textContent).toContain("restored"));
    await vi.waitFor(() =>
      expect(document.querySelector("#restore-selected-trash")?.textContent).toContain("(1)"),
    );
    expect(document.querySelector('[data-select-trash="tx-one"]').checked).toBe(false);
    expect(document.querySelector('[data-select-trash="tx-two"]').checked).toBe(true);

    await mount("trash", {
      overrides: { "POST /api/admin/trash/restore": new Error("bulk restore failed") },
    });
    await vi.waitFor(() => expect(document.querySelectorAll("[data-select-trash]")).toHaveLength(2));
    click(document.querySelector('[data-select-trash="tx-one"]'));
    click(document.querySelector('[data-select-trash="tx-two"]'));
    await vi.waitFor(() =>
      expect(document.querySelector("#restore-selected-trash")?.textContent).toContain("(2)"),
    );
    click(document.querySelector("#restore-selected-trash"));
    submit(await confirmDialog("failed surgical restore"));
    await vi.waitFor(() => expect(document.querySelector(".toast")?.textContent).toContain("bulk restore failed"));
    expect(document.querySelector("#restore-selected-trash")?.textContent).toContain("(2)");
  });
});
