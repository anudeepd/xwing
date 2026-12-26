import { act, createElement, type ReactElement } from "../../frontend/node_modules/react";
import { createRoot, type Root } from "../../frontend/node_modules/react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { AppProviders } from "../../frontend/src/providers";
import { OverviewView } from "../../frontend/src/screens/admin/overview";
import { UsersView } from "../../frontend/src/screens/admin/users-view";
import { ActivityView } from "../../frontend/src/screens/admin/activity-view";
import { TrashView } from "../../frontend/src/screens/admin/trash-view";
import {
  DEFAULT_FILTERS,
  type ActivityEvent,
  type ActivitySummary,
  type Metrics,
  type PermissionSet,
  type TrashTransaction,
  type UserRecord,
} from "../../frontend/src/screens/admin/types";
import {
  ConsoleCard,
  CountBadge,
  EmptyPad,
  PermissionBadges,
  PermissionPill,
  StatValue,
  activityDetails,
  activityLabel,
  count,
  formatTimestamp,
  formatUptime,
  usernameError,
} from "../../frontend/src/screens/admin/shared";
import { authSession, errorMessage, invalidateAdmin } from "../../frontend/src/screens/admin/api";

(globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT =
  true;

type AdminCall = {
  method: string;
  path: string;
  search: string;
  url: URL;
  init: RequestInit;
};

function makeStorage() {
  const data = new Map<string, string>();
  return {
    getItem: (key: string) => (data.has(String(key)) ? (data.get(String(key)) as string) : null),
    setItem: (key: string, value: string) => data.set(String(key), String(value)),
    removeItem: (key: string) => data.delete(String(key)),
    clear: () => data.clear(),
    key: (index: number) => [...data.keys()][index] ?? null,
    get length() {
      return data.size;
    },
  };
}

function setMedia(mobile: boolean): void {
  window.matchMedia = vi.fn((query: string) => ({
    matches: mobile
      ? query.includes("max-width") || query.includes("pointer: coarse")
      : query.includes("min-width"),
    media: query,
    onchange: null,
    addEventListener() {},
    removeEventListener() {},
    addListener() {},
    removeListener() {},
    dispatchEvent() {
      return false;
    },
  })) as unknown as typeof window.matchMedia;
}

function jsonResponse(body: unknown, status = 200, url = `${window.location.origin}/api/admin`) {
  return {
    ok: status >= 200 && status < 300,
    status,
    url,
    headers: new Headers({ "content-type": "application/json" }),
    json: async () => body,
  };
}

function setInputValue(input: HTMLInputElement, value: string): void {
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set?.call(input, value);
  input.dispatchEvent(new Event("input", { bubbles: true }));
}

async function clickElement(element: Element): Promise<void> {
  await act(async () => {
    (element as HTMLElement).click();
  });
}

async function dispatch(element: Element, event: Event): Promise<Event> {
  await act(async () => {
    element.dispatchEvent(event);
  });
  return event;
}

async function submitForm(form: HTMLFormElement): Promise<void> {
  await dispatch(form, new Event("submit", { bubbles: true, cancelable: true }));
}

function buttonsIn(scope: ParentNode = document): HTMLButtonElement[] {
  return [...scope.querySelectorAll("button")] as HTMLButtonElement[];
}

function buttonByText(text: string, scope: ParentNode = document): HTMLButtonElement | undefined {
  return buttonsIn(scope).find(
    (button) => button.textContent?.replace(/\s+/g, " ").trim() === text,
  );
}

async function clickButton(text: string, scope: ParentNode = document): Promise<void> {
  const button = buttonByText(text, scope);
  if (!button) throw new Error(`No button named ${text}`);
  await clickElement(button);
}

function modal(): HTMLElement | null {
  return document.querySelector(".mantine-Modal-content");
}

async function waitForModal(): Promise<HTMLElement> {
  return vi.waitFor(() => {
    const dialog = modal();
    expect(dialog).not.toBeNull();
    return dialog as HTMLElement;
  });
}

async function clickMenuItem(text: string): Promise<void> {
  const item = await vi.waitFor(() => {
    const found = [...document.querySelectorAll('[role="menuitem"]')].find((node) =>
      node.textContent?.includes(text),
    );
    expect(found).toBeTruthy();
    return found as HTMLElement;
  });
  await clickElement(item);
}

async function chooseSelectOption(id: string, optionText: string): Promise<void> {
  const input = document.getElementById(id) as HTMLElement;
  await clickElement(input);
  const option = await vi.waitFor(() => {
    const found = [...document.querySelectorAll('[role="option"]')].find(
      (node) => node.textContent?.replace(/\s+/g, " ").trim() === optionText,
    );
    expect(found).toBeTruthy();
    return found as HTMLElement;
  });
  await clickElement(option);
}

let directRoots: Root[] = [];

function visibleText(node: ParentNode): string {
  if (node instanceof Element) {
    const clone = node.cloneNode(true) as Element;
    clone.querySelectorAll("style, script").forEach((element) => element.remove());
    return clone.textContent ?? "";
  }
  return node.textContent ?? "";
}

async function renderDirect(element: ReactElement): Promise<{
  container: HTMLDivElement;
  root: Root;
}> {
  const container = document.createElement("div");
  document.body.append(container);
  const root = createRoot(container);
  directRoots.push(root);
  await act(async () => {
    root.render(createElement(AppProviders, null, element));
  });
  return { container, root };
}

async function rerenderDirect(root: Root, element: ReactElement): Promise<void> {
  await act(async () => {
    root.render(createElement(AppProviders, null, element));
  });
}

async function unmountDirectRoots(): Promise<void> {
  for (const root of directRoots.splice(0)) {
    await act(async () => root.unmount());
  }
}

const alice: UserRecord = {
  username: "alice",
  permissions: { read: true, write: false, delete: false },
};
const defaultMetrics: Metrics = {
  configured_users: 1,
  active_users: 1,
  activity_events: 0,
  active_window_minutes: 5,
  storage: { files: 1, bytes: 1024 },
  trash: { items: 0, bytes: 0 },
  system: {
    healthy: true,
    version: "0.5.1",
    uptime_seconds: 3600,
    memory_rss_bytes: 1024,
    memory_budget_bytes: 1024 * 1024,
    active_connections: 1,
    max_connections: 256,
  },
  volume: { total_bytes: 4096, available_bytes: 2048, root: "/data" },
};

function installAdminFetch(overrides: Record<string, unknown> = {}) {
  const calls: AdminCall[] = [];
  const fetchMock = vi.fn(async (input: unknown, init: RequestInit = {}) => {
    const url = new URL(String(input), window.location.origin);
    const method = (init.method || "GET").toUpperCase();
    calls.push({ method, path: url.pathname, search: url.search, url, init });
    const key = `${method} ${url.pathname}${url.search}`;
    const baseKey = `${method} ${url.pathname}`;
    let override = overrides[key] ?? overrides[baseKey];
    if (typeof override === "function") override = await override(url, init);
    if (override instanceof Error) throw override;
    if (override !== undefined) {
      if (override && typeof override === "object") {
        const spec = override as { status?: number; body?: unknown };
        if ("status" in spec && "body" in spec) {
          return jsonResponse(spec.body, spec.status ?? 200, url.href);
        }
      }
      return jsonResponse(override, 200, url.href);
    }
    if (method === "POST" && url.pathname === "/api/admin/users") {
      return jsonResponse({ restart_required: false }, 200, url.href);
    }
    if (method === "DELETE" && url.pathname.startsWith("/api/admin/users/")) {
      return jsonResponse({ restart_required: false }, 200, url.href);
    }
    if (method === "POST" && url.pathname === "/api/admin/trash/restore") {
      return jsonResponse({ restored: 1 }, 200, url.href);
    }
    if (method === "DELETE" && url.pathname === "/api/admin/trash") {
      return jsonResponse({ deleted: 1 }, 200, url.href);
    }
    if (method === "POST" && url.pathname.endsWith("/restore")) {
      return jsonResponse({ restored: 1 }, 200, url.href);
    }
    if (method === "DELETE" && url.pathname.startsWith("/api/admin/trash/")) {
      return jsonResponse({ deleted: 1 }, 200, url.href);
    }
    if (method === "DELETE" && url.pathname === "/api/admin/activity") {
      return jsonResponse({ deleted: 1, older_than_days: 90 }, 200, url.href);
    }
    if (url.pathname === "/api/admin/metrics") {
      return jsonResponse(defaultMetrics, 200, url.href);
    }
    if (url.pathname === "/api/admin/users") {
      return jsonResponse({ users: [alice], default: null }, 200, url.href);
    }
    if (url.pathname === "/api/admin/trash") {
      return jsonResponse({ transactions: [] }, 200, url.href);
    }
    if (url.pathname === "/api/admin/activity") {
      return jsonResponse(
        {
          events: [],
          summary: { event_count: 0, active_users: 0, by_user: [] },
        },
        200,
        url.href,
      );
    }
    return jsonResponse({ detail: `Unhandled ${key}` }, 500, url.href);
  });
  vi.stubGlobal("fetch", fetchMock);
  return { fetchMock, calls };
}

async function mountAdmin(
  options: {
    tab?: string;
    mobile?: boolean;
    overrides?: Record<string, unknown>;
    bootstrap?: string;
    skipWait?: boolean;
  } = {},
) {
  vi.resetModules();
  window.history.replaceState(null, "", options.tab ? `?tab=${options.tab}` : "/admin");
  document.body.dataset.authIdleTimeout = "0";
  setMedia(Boolean(options.mobile));
  const win = window as typeof window & { __xwingAdminRoot?: Root };
  if (win.__xwingAdminRoot) {
    await act(async () => win.__xwingAdminRoot?.unmount());
  }
  win.__xwingAdminRoot = undefined;
  document.body.innerHTML = `
    <div id="admin-root"></div>
    <div id="auth-overlay" hidden>
      <h2 id="auth-overlay-title"></h2>
      <p id="auth-overlay-message"></p>
      <button id="auth-overlay-action"></button>
    </div>
    <script id="admin-bootstrap" type="application/json">${
      options.bootstrap ?? '{"user":"admin","ldapConfigured":false}'
    }</script>
  `;
  const harness = installAdminFetch(options.overrides ?? {});
  try {
    // Module isolation reloads Mantine's store, so import it again to clear stale notifications.
    const { notifications } =
      await import("../../frontend/node_modules/@mantine/notifications/esm/index.mjs");
    notifications.clean();
  } catch {
    /* notifications are cleared only when the store is available */
  }
  await act(async () => {
    // The console mounts from top-level bootstrap DOM, so each test needs a fresh module evaluation.
    await import("../../frontend/src/admin.tsx?admin-extra-coverage");
  });
  if (!options.skipWait) {
    await vi.waitFor(() => expect(document.querySelector("#admin-view")).not.toBeNull());
  }
  return harness;
}

async function unmountAdmin(): Promise<void> {
  const win = window as typeof window & { __xwingAdminRoot?: Root };
  if (win.__xwingAdminRoot) {
    await act(async () => win.__xwingAdminRoot?.unmount());
  }
  win.__xwingAdminRoot = undefined;
}

beforeEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
  globalThis.ResizeObserver = class {
    observe() {}
    unobserve() {}
    disconnect() {}
  } as unknown as typeof ResizeObserver;
  globalThis.IntersectionObserver = class {
    observe() {}
    unobserve() {}
    disconnect() {}
  } as unknown as typeof IntersectionObserver;
  globalThis.requestAnimationFrame = (callback) =>
    setTimeout(() => callback(Date.now()), 0) as unknown as number;
  globalThis.cancelAnimationFrame = (handle) => clearTimeout(handle);
  Element.prototype.scrollIntoView = vi.fn();
  vi.spyOn(authSession, "authFetch").mockImplementation(async (input, init) =>
    globalThis.fetch(input as RequestInfo | URL, init),
  );
  const storage = makeStorage();
  vi.stubGlobal("localStorage", storage);
  Object.defineProperty(window, "localStorage", { configurable: true, value: storage });
  setMedia(false);
  document.body.innerHTML = "";
});

afterEach(async () => {
  await unmountDirectRoots();
  await unmountAdmin();
  document.body.innerHTML = "";
  delete document.body.dataset.authIdleTimeout;
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

describe("admin shared helpers", () => {
  it("formats timestamps, uptimes and counts", () => {
    expect(formatTimestamp("not-a-date")).toBe("not-a-date");
    expect(formatTimestamp("2026-08-01T12:34:56")).toMatch(/^2026-08-01 12:34:56$/);
    expect(formatUptime(0)).toBe("0m");
    expect(formatUptime(Number.NaN)).toBe("0m");
    expect(formatUptime(-5)).toBe("0m");
    expect(formatUptime(90061)).toBe("1d 1h");
    expect(formatUptime(3661)).toBe("1h 1m");
    expect(formatUptime(120)).toBe("2m");
    expect(count(1, "file")).toBe("1 file");
    expect(count(2, "file")).toBe("2 files");
  });

  it("labels activity methods and resolves every detail shape", () => {
    expect(activityLabel("bulk_delete")).toBe("Moved selected items to trash");
    expect(activityLabel("admin_custom_event")).toBe("custom event");
    expect(activityLabel("plain_method")).toBe("plain method");

    const event = (method: string, details: string | null): ActivityEvent => ({
      occurred_at: "2026-08-01T12:00:00+00:00",
      username: "alice",
      method,
      path: "/path",
      details,
      status_code: 200,
      duration_ms: 1,
    });
    const details = (method: string, raw: string | null) => activityDetails(event(method, raw));

    expect(details("upload", null)).toEqual({ summary: null, paths: [] });
    expect(details("upload", "{broken")).toEqual({ summary: null, paths: [] });
    expect(details("upload", "null")).toEqual({ summary: null, paths: [] });
    expect(details("upload", "5")).toEqual({ summary: null, paths: [] });
    expect(details("upload", "[]")).toEqual({ summary: null, paths: [] });
    expect(details("unknown", JSON.stringify({ paths: [] }))).toEqual({
      summary: null,
      paths: [],
    });
    expect(
      details("bulk_delete", JSON.stringify({ paths: ["/a", "", 3, null], count: 2 })),
    ).toEqual({ summary: "2 items: /a", paths: ["/a"] });
    expect(
      details("bulk_delete", JSON.stringify({ paths: ["/a", "/b", "/c", "/d"], count: 4 })),
    ).toEqual({ summary: "4 items: /a, /b, /c, +1 more", paths: ["/a", "/b", "/c", "/d"] });
    expect(details("bulk_delete", JSON.stringify({ paths: ["/a", "/b"], count: 2 }))).toEqual({
      summary: "2 items: /a, /b",
      paths: ["/a", "/b"],
    });
    expect(details("other", JSON.stringify({ paths: ["/a", "/b", "/c", "/d"] }))).toEqual({
      summary: "/a, /b, /c, +1 more",
      paths: ["/a", "/b", "/c", "/d"],
    });
    expect(details("other", JSON.stringify({ count: 3 }))).toEqual({
      summary: "3 items",
      paths: [],
    });
    expect(details("other", JSON.stringify({ restored: 1 }))).toEqual({
      summary: "1 item",
      paths: [],
    });
    expect(details("other", JSON.stringify({ deleted: 2 }))).toEqual({
      summary: "2 items",
      paths: [],
    });
    expect(details("upload", JSON.stringify({ count: 0, bytes: 2048 }))).toEqual({
      summary: "2.0 KB",
      paths: [],
    });
    expect(details("upload", JSON.stringify({ bytes: "unknown" }))).toEqual({
      summary: null,
      paths: [],
    });
    expect(details("admin_user_upsert", JSON.stringify({ username: "carol" }))).toEqual({
      summary: "carol",
      paths: [],
    });
    expect(details("admin_user_upsert", JSON.stringify({}))).toEqual({
      summary: null,
      paths: [],
    });
    expect(details("admin_user_delete", JSON.stringify({ username: "dave" }))).toEqual({
      summary: "dave",
      paths: [],
    });
    expect(details("admin_user_delete", JSON.stringify({ username: 5 }))).toEqual({
      summary: null,
      paths: [],
    });
    expect(details("admin_audit_purge", JSON.stringify({ older_than_days: 30 }))).toEqual({
      summary: "Older than 30 days",
      paths: [],
    });
    expect(details("admin_audit_purge", JSON.stringify({ older_than_days: "soon" }))).toEqual({
      summary: null,
      paths: [],
    });
    expect(details("other", JSON.stringify({ unknown: true }))).toEqual({
      summary: null,
      paths: [],
    });
  });

  it("validates usernames for every rejection reason", () => {
    expect(usernameError("")).toBe("Enter a username.");
    expect(usernameError("   ")).toBe("Enter a username.");
    expect(usernameError("*")).toBe("A username cannot be the wildcard.");
    expect(usernameError("a/b")).toBe("A username cannot contain a slash.");
    expect(usernameError("a".repeat(129))).toBe("A username is limited to 128 characters.");
    expect(usernameError("bad\u0001name")).toBe("A username cannot contain control characters.");
    expect(usernameError("bad\u007fname")).toBe("A username cannot contain control characters.");
    expect(usernameError("alice")).toBeNull();
    expect(usernameError("a".repeat(128))).toBeNull();
  });
});

describe("admin api transport", () => {
  it("formats errors, merges request init and falls back when error bodies fail", async () => {
    expect(errorMessage(new Error("digest failed"))).toBe("digest failed");
    expect(errorMessage("plain failure")).toBe("Something went wrong");
    expect(errorMessage(null)).toBe("Something went wrong");

    vi.resetModules();
    document.body.dataset.authIdleTimeout = "0";
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => ({
        ok: false,
        status: 503,
        url: `${window.location.origin}/api/admin/users`,
        json: async () => {
          throw new Error("no body");
        },
      })),
    );
    // The auth session captures fetch at import time; reload it after each fetch stub.
    const api = await import("../../frontend/src/screens/admin/api.ts?admin-api-direct");
    await expect(api.adminApi("/api/admin/users")).rejects.toThrow("Request failed (503)");

    vi.stubGlobal(
      "fetch",
      vi.fn(async () => ({
        ok: false,
        status: 409,
        url: `${window.location.origin}/api/admin/users`,
        json: async () => ({ detail: "" }),
      })),
    );
    const api2 = await import("../../frontend/src/screens/admin/api.ts?admin-api-direct-2");
    await expect(api2.adminApi("/api/admin/users")).rejects.toThrow("Request failed (409)");

    vi.stubGlobal(
      "fetch",
      vi.fn(async () => ({
        ok: false,
        status: 400,
        url: `${window.location.origin}/api/admin/users`,
        json: async () => ({ detail: "Invalid payload" }),
      })),
    );
    const api3 = await import("../../frontend/src/screens/admin/api.ts?admin-api-direct-3");
    await expect(api3.adminApi("/api/admin/users")).rejects.toThrow("Invalid payload");

    const fetchMock = vi.fn(async (_input: unknown, init: RequestInit = {}) => ({
      ok: true,
      status: 200,
      url: `${window.location.origin}/api/admin/users`,
      json: async () => ({ method: init.method ?? "GET", headers: init.headers }),
    }));
    vi.stubGlobal("fetch", fetchMock);
    const api4 = await import("../../frontend/src/screens/admin/api.ts?admin-api-direct-4");
    const result = await api4.adminApi<{ method: string; headers: Record<string, string> }>(
      "/api/admin/users",
      { method: "POST", headers: { "X-Test": "1" } },
    );
    expect(result.method).toBe("POST");
    expect(result.headers).toMatchObject({
      "Content-Type": "application/json",
      "X-Test": "1",
    });
    expect(fetchMock).toHaveBeenCalledWith(
      "/api/admin/users",
      expect.objectContaining({ credentials: "same-origin", method: "POST" }),
    );

    expect(api4.activityQueryString({ username: "", since: "", scope: "file" })).toBe(
      "/api/admin/activity?limit=200&scope=file",
    );
    expect(api4.activityQueryString({ username: "alice", since: "2026-08-01", scope: "all" })).toBe(
      "/api/admin/activity?limit=200&username=alice&since=2026-08-01T00%3A00%3A00%2B00%3A00&scope=all",
    );
    expect(api4.ACTIVITY_PREVIEW_URL).toBe("/api/admin/activity?limit=8&scope=file");
  });

  it("invalidates the requested view plus shared surfaces", () => {
    const invalidateQueries = vi.fn();
    const client = { invalidateQueries } as unknown as Parameters<typeof invalidateAdmin>[0];

    invalidateAdmin(client, "users");
    expect(invalidateQueries.mock.calls.map(([arg]) => arg)).toEqual([
      { queryKey: ["admin", "users"] },
      { queryKey: ["admin", "activity-preview"] },
      { queryKey: ["admin", "metrics"] },
    ]);

    invalidateQueries.mockClear();
    invalidateAdmin(client, "metrics");
    expect(invalidateQueries.mock.calls.map(([arg]) => arg)).toEqual([
      { queryKey: ["admin", "metrics"] },
      { queryKey: ["admin", "activity-preview"] },
    ]);
  });
});

describe("admin shared components", () => {
  it("renders pills, badges, cards and compact layout helpers", async () => {
    const { container } = await renderDirect(
      createElement(
        "div",
        null,
        createElement(PermissionPill, { permission: "read", granted: true }),
        createElement(PermissionPill, {
          permission: "custom" as unknown as keyof PermissionSet,
          granted: false,
        }),
        createElement(PermissionBadges, {
          permissions: { read: true, write: false, delete: true },
          wrap: true,
        }),
        createElement(PermissionBadges, {
          permissions: { read: false, write: true, delete: false },
        }),
        createElement(CountBadge, { value: 3 }),
        createElement(ConsoleCard, null, "Plain card"),
        createElement(ConsoleCard, { className: "extra-card", padding: 0 }, "Extra card"),
        createElement(StatValue, null, "42"),
        createElement(EmptyPad),
      ),
    );
    expect(container.querySelector('[aria-label="Read: granted"]')?.textContent).toBe("✓ Read");
    expect(container.querySelector('[aria-label="custom: revoked"]')?.textContent).toBe("custom");
    expect(container.querySelectorAll('[role="listitem"]')).toHaveLength(6);
    expect(container.querySelector(".xw-pill--neutral.xw-numeric")?.textContent).toBe("3");
    expect(container.querySelector(".extra-card")).not.toBeNull();
    expect(visibleText(container)).toContain("Plain card");
    expect(visibleText(container)).toContain("42");
    expect(container.querySelector(".xw-kpi-value")?.textContent).toBe("42");
  });
});

describe("overview view states", () => {
  it("renders string KPI values and unavailable health details", async () => {
    const metrics = {
      configured_users: "12" as unknown as number,
      active_users: 0,
      activity_events: 0,
      active_window_minutes: 5,
      storage: { files: 0, bytes: 0 },
      trash: { items: 0, bytes: 0 },
      volume: { total_bytes: 4096, available_bytes: 2048 },
    } as Metrics;
    const { container } = await renderDirect(createElement(OverviewView, { metrics }));
    const text = visibleText(container);
    expect(text).toContain("12");
    expect(text).toContain("Health status unavailable");
    expect(text).toContain("Memory: not reported");
    expect(text).toContain("Connections: not reported");
    expect(container.querySelector('[role="progressbar"]')?.getAttribute("aria-label")).toBe(
      "Memory RSS: not reported",
    );
    expect(text).toContain("2.0 KB available on /");
    expect(container.querySelector(".xw-pill--neutral")?.textContent).toBe(
      "Health status unavailable",
    );
  });

  it("renders degraded high-memory health and zero-capacity volume segments", async () => {
    const metrics: Metrics = {
      configured_users: 0,
      active_users: 0,
      activity_events: 0,
      active_window_minutes: 5,
      storage: { files: 0, bytes: 0 },
      trash: { items: 0, bytes: 0 },
      system: {
        healthy: false,
        version: "9.9.9",
        uptime_seconds: 120,
        memory_rss_bytes: 95,
        memory_budget_bytes: 100,
        active_connections: 0,
      },
      volume: { total_bytes: 0, available_bytes: 100 },
    };
    const { container } = await renderDirect(createElement(OverviewView, { metrics }));
    const text = visibleText(container);
    expect(text).toContain("Degraded");
    expect(text).toContain("9.9.9");
    expect(text).toContain("Up 2m");
    expect(text).toContain("Memory: 95 B / 100 B (95%)");
    expect(container.querySelector('[role="progressbar"]')?.getAttribute("aria-label")).toBe(
      "Memory RSS: 95 B of 100 B (95%)",
    );
    expect(text).toContain("0 B in X-wing storage");
    expect(container.querySelector(".xw-pill--danger")?.textContent).toContain("Degraded");
    expect(container.querySelectorAll(".xw-volume-bar > div")).toHaveLength(0);
  });

  it("renders healthy health without a memory budget", async () => {
    const metrics: Metrics = {
      configured_users: 1,
      active_users: 1,
      activity_events: 0,
      active_window_minutes: 5,
      storage: { files: 0, bytes: 0 },
      trash: { items: 0, bytes: 0 },
      system: {
        healthy: true,
        version: "1.0.0",
        uptime_seconds: 0,
        memory_rss_bytes: 0,
        memory_budget_bytes: 0,
        active_connections: 0,
      },
      volume: { total_bytes: 100, available_bytes: 50 },
    };
    const { container } = await renderDirect(createElement(OverviewView, { metrics }));
    const text = visibleText(container);
    expect(text).toContain("Healthy");
    expect(text).toContain("Memory: 0 B / 0 B (0%)");
    expect(container.querySelector('[role="progressbar"]')?.getAttribute("aria-label")).toBe(
      "Memory RSS: 0 B of 0 B (0%)",
    );
    expect(text).toContain("50 B available on /");
  });

  it("renders the overview skeleton while metrics are missing", async () => {
    const { container } = await renderDirect(createElement(OverviewView, { metrics: undefined }));
    expect(container.querySelector('[aria-busy="true"]')).not.toBeNull();
    expect(container.querySelectorAll(".mantine-Skeleton-root")).toHaveLength(6);
  });
});

describe("users view interactions", () => {
  it("saves selected permissions, deletes the edited user and cancels removal", async () => {
    const savedBodies: Array<Record<string, unknown>> = [];
    const deletePaths: string[] = [];
    vi.stubGlobal(
      "fetch",
      vi.fn(async (input: unknown, init: RequestInit = {}) => {
        const url = new URL(String(input), window.location.origin);
        const method = (init.method || "GET").toUpperCase();
        if (method === "POST") {
          savedBodies.push(JSON.parse(String(init.body)));
          return jsonResponse({ restart_required: false }, 200, url.href);
        }
        if (method === "DELETE") {
          deletePaths.push(url.pathname);
          return jsonResponse({ restart_required: true }, 200, url.href);
        }
        return jsonResponse({}, 200, url.href);
      }),
    );

    const { container } = await renderDirect(
      createElement(UsersView, { users: [alice], defaultPermissions: null }),
    );
    await vi.waitFor(() =>
      expect(document.querySelector('input[type="checkbox"][value="write"]')).not.toBeNull(),
    );
    const writeBox = document.querySelector(
      'input[type="checkbox"][value="write"]',
    ) as HTMLInputElement;
    await clickElement(writeBox);
    expect(writeBox.checked).toBe(true);

    const usernameInput = document.getElementById("username") as HTMLInputElement;
    await act(async () => setInputValue(usernameInput, "dave"));
    await submitForm(document.getElementById("user-form") as HTMLFormElement);
    await vi.waitFor(() => expect(savedBodies).toHaveLength(1));
    expect(savedBodies[0]).toMatchObject({
      username: "dave",
      original_username: null,
      permissions: { read: true, write: true, delete: false },
    });
    await vi.waitFor(() =>
      expect((document.getElementById("username") as HTMLInputElement).value).toBe(""),
    );

    const editButton = container.querySelector('button[aria-label="Edit alice"]') as HTMLElement;
    await clickElement(editButton);
    expect(document.getElementById("user-form")?.getAttribute("aria-label")).toBe(
      "Edit user: alice",
    );

    const removeButton = container.querySelector(
      'button[aria-label="Remove alice"]',
    ) as HTMLElement;
    await clickElement(removeButton);
    const dialog = await waitForModal();
    expect(dialog.textContent).toContain("Remove alice?");
    const confirmRemove = buttonByText("Remove user", dialog) as HTMLButtonElement;
    await act(async () => {
      confirmRemove.click();
    });
    if (confirmRemove.isConnected) {
      await act(async () => {
        confirmRemove.click();
      });
    }
    await vi.waitFor(() => expect(deletePaths).toEqual(["/api/admin/users/alice"]));
    await vi.waitFor(() =>
      expect(document.getElementById("user-form")?.getAttribute("aria-label")).toBe("Add user"),
    );

    await clickElement(container.querySelector('button[aria-label="Remove alice"]') as HTMLElement);
    const cancelDialog = await waitForModal();
    await clickButton("Cancel", cancelDialog);
    await vi.waitFor(() => expect(modal()).toBeNull());
  });

  it("renders mobile user rows and opens edit and remove actions from the row menu", async () => {
    setMedia(true);
    const { container, root } = await renderDirect(
      createElement(UsersView, { users: [alice], defaultPermissions: null }),
    );
    await vi.waitFor(() => expect(container.querySelector(".xw-mobile-user-row")).not.toBeNull());
    expect(container.querySelector(".xw-mobile-user-list")).not.toBeNull();
    expect(visibleText(container)).toContain("alice");
    expect(container.querySelectorAll(".xw-pill[aria-label]").length).toBeGreaterThan(0);

    const menuButton = () =>
      container.querySelector('button[aria-label="User actions for alice"]') as HTMLElement;
    await clickElement(menuButton());
    await clickMenuItem("Edit");
    expect(document.getElementById("user-form")?.getAttribute("aria-label")).toBe(
      "Edit user: alice",
    );
    expect((document.getElementById("username") as HTMLInputElement).value).toBe("alice");

    await clickElement(menuButton());
    await clickMenuItem("Remove");
    const dialog = await waitForModal();
    expect(dialog.textContent).toContain("Remove alice?");
    await clickButton("Cancel", dialog);
    await vi.waitFor(() => expect(modal()).toBeNull());

    await rerenderDirect(root, createElement(UsersView, { users: [], defaultPermissions: null }));
    await vi.waitFor(() => expect(visibleText(container)).toContain("No users configured"));
    expect(container.querySelector(".xw-mobile-user-list")).toBeNull();
  });
});

describe("activity view interactions", () => {
  const sampleEvents: ActivityEvent[] = [
    {
      occurred_at: "2026-08-01T12:00:00+00:00",
      username: "alice",
      method: "upload",
      path: "/one.txt",
      details: JSON.stringify({ bytes: 2048 }),
      status_code: 200,
      duration_ms: 1,
    },
    {
      occurred_at: "2026-08-01T12:01:00+00:00",
      username: "bob",
      method: "custom_thing",
      path: "/two.txt",
      details: "{bad",
      status_code: 500,
      duration_ms: 2,
    },
  ];
  const summary: ActivitySummary = {
    event_count: 2,
    active_users: 2,
    by_user: [{ username: "alice", event_count: 1 }],
  };

  it("applies changed and reset scope filters from the select", async () => {
    const onApplyFilters = vi.fn();
    await renderDirect(
      createElement(ActivityView, {
        events: sampleEvents,
        summary,
        filters: { ...DEFAULT_FILTERS },
        onApplyFilters,
        onResetFilters: vi.fn(),
        onRefresh: vi.fn(),
        error: null,
        onRetry: vi.fn(),
      }),
    );
    await vi.waitFor(() => expect(document.getElementById("activity-filter")).not.toBeNull());

    await chooseSelectOption("activity-scope", "All events");
    const form = document.getElementById("activity-filter") as HTMLFormElement;
    await submitForm(form);
    expect(onApplyFilters).toHaveBeenLastCalledWith({
      username: "",
      since: "",
      scope: "all",
    });

    await chooseSelectOption("activity-scope", "All events");
    await submitForm(form);
    expect(onApplyFilters).toHaveBeenLastCalledWith({
      username: "",
      since: "",
      scope: "file",
    });
  });

  it("renders mobile activity rows and the mobile empty state", async () => {
    setMedia(true);
    const { container, root } = await renderDirect(
      createElement(ActivityView, {
        events: sampleEvents,
        summary,
        filters: { ...DEFAULT_FILTERS },
        onApplyFilters: vi.fn(),
        onResetFilters: vi.fn(),
        onRefresh: vi.fn(),
        error: null,
        onRetry: vi.fn(),
      }),
    );
    await vi.waitFor(() =>
      expect(container.querySelectorAll(".xw-mobile-activity-row")).toHaveLength(2),
    );
    expect(container.querySelector(".xw-mobile-activity")).not.toBeNull();
    expect(visibleText(container)).toContain("Audit Log");
    expect(visibleText(container)).toContain("2 shown events · 2 total events");
    expect(container.querySelector(".xw-mobile-activity-row")?.textContent).toContain("/one.txt");

    await rerenderDirect(
      root,
      createElement(ActivityView, {
        events: [],
        summary: { event_count: 0, active_users: 0, by_user: [] },
        filters: { ...DEFAULT_FILTERS },
        onApplyFilters: vi.fn(),
        onResetFilters: vi.fn(),
        onRefresh: vi.fn(),
        error: null,
        onRetry: vi.fn(),
      }),
    );
    await vi.waitFor(() => expect(visibleText(container)).toContain("No activity matches filter"));
    expect(container.querySelector(".xw-mobile-activity")).toBeNull();
  });

  it("shows an error alert and invokes retry", async () => {
    const onRetry = vi.fn();
    const { container } = await renderDirect(
      createElement(ActivityView, {
        events: sampleEvents,
        summary,
        filters: { ...DEFAULT_FILTERS },
        onApplyFilters: vi.fn(),
        onResetFilters: vi.fn(),
        onRefresh: vi.fn(),
        error: "refresh failed",
        onRetry,
      }),
    );
    await vi.waitFor(() => expect(container.querySelector(".xw-danger-alert")).not.toBeNull());
    expect(visibleText(container)).toContain("refresh failed");
    await clickButton("Retry", container);
    expect(onRetry).toHaveBeenCalledTimes(1);
  });
});

describe("trash view interactions", () => {
  const tx = (
    id: string,
    user: string,
    items: Array<{ path: string; kind: string; size: number }>,
  ): TrashTransaction => ({
    transaction_id: id,
    user,
    created: "2026-08-01T12:00:00+00:00",
    size: 10,
    items,
  });
  const item = (path: string) => ({ path, kind: "file", size: 1 });

  it("selects rows, clears stale selections and runs desktop row menu actions", async () => {
    const calls: string[] = [];
    vi.stubGlobal(
      "fetch",
      vi.fn(async (input: unknown, init: RequestInit = {}) => {
        const url = new URL(String(input), window.location.origin);
        const method = (init.method || "GET").toUpperCase();
        calls.push(`${method} ${url.pathname}`);
        return jsonResponse(method === "POST" ? { restored: 1 } : { deleted: 1 }, 200, url.href);
      }),
    );
    const transactions = [
      tx("t1", "alice", [item("/a"), item("/b"), item("/c")]),
      tx("t2", "bob", []),
      tx("t3", "carol", [item("/d")]),
    ];
    const { container, root } = await renderDirect(createElement(TrashView, { transactions }));
    await vi.waitFor(() =>
      expect(container.querySelectorAll("tbody tr[data-row-index]")).toHaveLength(3),
    );
    expect(visibleText(container)).toContain("+1 more");
    expect(container.querySelector('button[aria-label="Restore trash item"]')).not.toBeNull();

    const row = (text: string) =>
      [...container.querySelectorAll("tbody tr[data-row-index]")].find((node) =>
        node.textContent?.includes(text),
      ) as HTMLElement;

    await dispatch(
      row("/a"),
      new MouseEvent("click", { bubbles: true, cancelable: true, shiftKey: true }),
    );
    await vi.waitFor(() => expect(container.textContent).toContain("· 1 selected"));
    await dispatch(row("/a"), new MouseEvent("click", { bubbles: true, cancelable: true }));
    await vi.waitFor(() => expect(container.textContent).not.toContain("· 1 selected"));
    await dispatch(row("/a"), new MouseEvent("click", { bubbles: true, cancelable: true }));
    await vi.waitFor(() => expect(container.textContent).toContain("· 1 selected"));

    await rerenderDirect(
      root,
      createElement(TrashView, {
        transactions: [
          tx("t1", "alice", [item("/a"), item("/b"), item("/c")]),
          tx("t2", "bob", []),
          tx("t3", "carol", [item("/d")]),
        ],
      }),
    );
    expect(visibleText(container)).toContain("· 1 selected");

    await rerenderDirect(
      root,
      createElement(TrashView, {
        transactions: [tx("t2", "bob", []), tx("t3", "carol", [item("/d")])],
      }),
    );
    await vi.waitFor(() => expect(container.textContent).not.toContain("· 1 selected"));
    await vi.waitFor(() =>
      expect(container.querySelectorAll("tbody tr[data-row-index]")).toHaveLength(2),
    );

    const menuButton = (user: string) =>
      container.querySelector(
        `button[aria-label="Actions for trash deleted by ${user}"]`,
      ) as HTMLElement;
    await clickElement(menuButton("carol"));
    await clickMenuItem("Restore");
    await vi.waitFor(() => expect(calls).toContain("POST /api/admin/trash/t3/restore"));

    await clickElement(menuButton("bob"));
    await clickMenuItem("Delete permanently");
    const dialog = await waitForModal();
    expect(dialog.textContent).toContain("Delete trash permanently?");
    await clickButton("Cancel", dialog);
    await vi.waitFor(() => expect(modal()).toBeNull());
    expect(calls.some((entry) => entry.startsWith("DELETE"))).toBe(false);

    await clickElement(menuButton("bob"));
    await clickMenuItem("Delete permanently");
    const confirmDialog = await waitForModal();
    const confirmDelete = buttonByText("Delete permanently", confirmDialog) as HTMLButtonElement;
    await act(async () => {
      confirmDelete.click();
    });
    if (confirmDelete.isConnected) {
      await act(async () => {
        confirmDelete.click();
      });
    }
    await vi.waitFor(() => expect(calls).toContain("DELETE /api/admin/trash/t2"));
  });

  it("renders mobile trash rows, menu actions and the empty state", async () => {
    setMedia(true);
    const calls: string[] = [];
    vi.stubGlobal(
      "fetch",
      vi.fn(async (input: unknown, init: RequestInit = {}) => {
        const url = new URL(String(input), window.location.origin);
        const method = (init.method || "GET").toUpperCase();
        calls.push(`${method} ${url.pathname}`);
        return jsonResponse(method === "POST" ? { restored: 1 } : { deleted: 1 }, 200, url.href);
      }),
    );
    const { container, root } = await renderDirect(
      createElement(TrashView, {
        transactions: [
          tx("m1", "alice", [item("/one"), item("/two"), item("/three")]),
          tx("m2", "bob", [item("/four")]),
        ],
      }),
    );
    await vi.waitFor(() =>
      expect(container.querySelectorAll(".xw-mobile-trash-row")).toHaveLength(2),
    );
    expect(visibleText(container)).toContain("+1 more");

    const menuButton = (user: string) =>
      container.querySelector(
        `button[aria-label="Actions for trash deleted by ${user}"]`,
      ) as HTMLElement;
    await clickElement(menuButton("alice"));
    await clickMenuItem("Restore");
    await vi.waitFor(() => expect(calls).toContain("POST /api/admin/trash/m1/restore"));

    await clickElement(menuButton("bob"));
    await clickMenuItem("Delete permanently");
    const dialog = await waitForModal();
    expect(dialog.textContent).toContain("Delete trash permanently?");
    await clickButton("Cancel", dialog);
    await vi.waitFor(() => expect(modal()).toBeNull());
    expect(calls.some((entry) => entry.startsWith("DELETE"))).toBe(false);

    await rerenderDirect(root, createElement(TrashView, { transactions: [] }));
    await vi.waitFor(() => expect(container.textContent).toContain("Trash is empty"));
    expect(buttonByText("Empty trash", container)?.disabled).toBe(true);
  });
});

describe("admin console integration edges", () => {
  it("switches tabs, refreshes the active tab and repeats the current tab", async () => {
    const { calls } = await mountAdmin({ tab: "overview" });
    await vi.waitFor(() => expect(document.querySelectorAll(".metric-card")).toHaveLength(4));
    const tab = (name: string) =>
      [...document.querySelectorAll('[role="tab"]')].find(
        (node) => node.textContent === name,
      ) as HTMLElement;

    const tabClicksBefore = calls.filter((call) => call.path === "/api/admin/metrics").length;
    await clickElement(tab("Overview"));
    expect(window.location.search).toBe("?tab=overview");

    await clickElement(tab("Users"));
    await vi.waitFor(() => expect(document.getElementById("user-form")).not.toBeNull());
    expect(window.location.search).toBe("?tab=users");

    await clickElement(tab("Overview"));
    await vi.waitFor(() => expect(window.location.search).toBe("?tab=overview"));
    await vi.waitFor(() =>
      expect(calls.filter((call) => call.path === "/api/admin/metrics").length).toBeGreaterThan(
        tabClicksBefore,
      ),
    );
  });

  it("handles nav, sign out, drawer closing and back-link modifier clicks", async () => {
    await mountAdmin({ tab: "overview" });
    await vi.waitFor(() => expect(document.querySelectorAll(".metric-card")).toHaveLength(4));

    const form = document.getElementById("logout-form") as HTMLFormElement;
    form.requestSubmit = vi.fn();
    form.submit = vi.fn();
    const signOut = () => document.querySelector('button[aria-label="Sign out"]') as HTMLElement;
    await clickElement(signOut());
    expect(form.requestSubmit).toHaveBeenCalledTimes(1);

    form.requestSubmit = undefined as unknown as HTMLFormElement["requestSubmit"];
    await clickElement(signOut());
    expect(form.submit).toHaveBeenCalledTimes(1);

    const adminLink = document.querySelector('.xw-navbar a[data-nav="admin"]') as HTMLElement;
    const adminEvent = await dispatch(
      adminLink,
      new MouseEvent("click", { bubbles: true, cancelable: true }),
    );
    expect(adminEvent.defaultPrevented).toBe(true);

    const preventDefault = (event: Event): void => {
      event.preventDefault();
    };
    document.addEventListener("click", preventDefault, true);
    try {
      for (const target of ["files", "transfers"]) {
        const link = document.querySelector(`.xw-navbar a[data-nav="${target}"]`) as HTMLElement;
        await dispatch(
          link,
          new MouseEvent("click", { bubbles: true, cancelable: true, ctrlKey: true }),
        );
      }
    } finally {
      document.removeEventListener("click", preventDefault, true);
    }

    const desktopBack = [...document.querySelectorAll('a[href="/"]')].find((node) =>
      node.textContent?.includes("Back to files"),
    ) as HTMLElement;
    const mobileBack = document.querySelector('a[aria-label="Back to files"]') as HTMLElement;
    document.addEventListener("click", preventDefault, true);
    try {
      for (const init of [
        { metaKey: true },
        { ctrlKey: true },
        { shiftKey: true },
        { altKey: true },
        { button: 1 },
      ]) {
        await dispatch(
          desktopBack,
          new MouseEvent("click", { bubbles: true, cancelable: true, ...init }),
        );
      }
      await dispatch(desktopBack, new MouseEvent("click", { bubbles: true, cancelable: true }));
      await dispatch(desktopBack, new MouseEvent("click", { bubbles: true, cancelable: true }));
      await dispatch(mobileBack, new MouseEvent("click", { bubbles: true, cancelable: true }));
    } finally {
      document.removeEventListener("click", preventDefault, true);
    }

    const openNav = document.querySelector('button[aria-label="Open navigation"]') as HTMLElement;
    await clickElement(openNav);
    const closeNav = await vi.waitFor(() => {
      const button = document.querySelector(
        'button[aria-label="Close navigation"]',
      ) as HTMLElement | null;
      expect(button).not.toBeNull();
      return button as HTMLElement;
    });
    await clickElement(closeNav);
    await vi.waitFor(() =>
      expect(document.querySelector('button[aria-label="Close navigation"]')).toBeNull(),
    );

    await clickElement(openNav);
    await vi.waitFor(() =>
      expect(document.querySelector('button[aria-label="Close navigation"]')).not.toBeNull(),
    );
    await act(async () => {
      document.dispatchEvent(
        new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }),
      );
    });
    await vi.waitFor(() =>
      expect(document.querySelector('button[aria-label="Close navigation"]')).toBeNull(),
    );
  });

  it("refetches unchanged activity filters and updates partial filter changes", async () => {
    const { calls } = await mountAdmin({ tab: "activity" });
    await vi.waitFor(() => expect(document.getElementById("activity-filter")).not.toBeNull());
    const activityCalls = () => calls.filter((call) => call.path === "/api/admin/activity");
    await vi.waitFor(() => expect(activityCalls().length).toBeGreaterThan(0));

    const form = document.getElementById("activity-filter") as HTMLFormElement;
    const before = activityCalls().length;
    await submitForm(form);
    await vi.waitFor(() => expect(activityCalls().length).toBeGreaterThan(before));

    await act(async () =>
      setInputValue(document.getElementById("activity-user") as HTMLInputElement, "alice"),
    );
    await submitForm(form);
    await vi.waitFor(() =>
      expect(
        activityCalls().some((call) => call.url.searchParams.get("username") === "alice"),
      ).toBe(true),
    );

    await act(async () =>
      setInputValue(document.getElementById("activity-since") as HTMLInputElement, "2026-08-01"),
    );
    await submitForm(form);
    await vi.waitFor(() =>
      expect(
        activityCalls().some(
          (call) =>
            call.url.searchParams.get("username") === "alice" &&
            call.url.searchParams.get("since") === "2026-08-01T00:00:00+00:00",
        ),
      ).toBe(true),
    );

    await chooseSelectOption("activity-scope", "All events");
    await submitForm(form);
    await vi.waitFor(() =>
      expect(
        activityCalls().some(
          (call) =>
            call.url.searchParams.get("username") === "alice" &&
            call.url.searchParams.get("since") === "2026-08-01T00:00:00+00:00" &&
            call.url.searchParams.get("scope") === "all",
        ),
      ).toBe(true),
    );

    const afterChanges = activityCalls().length;
    await submitForm(form);
    await vi.waitFor(() => expect(activityCalls().length).toBeGreaterThan(afterChanges));
  });

  it("renders the startup error when admin bootstrap JSON is malformed", async () => {
    vi.resetModules();
    await unmountAdmin();
    document.body.innerHTML = `
      <div id="admin-root"></div>
      <script id="admin-bootstrap" type="application/json">{bad json</script>
    `;
    await act(async () => {
      // A separate module query re-runs the bootstrap DOM side effect for this malformed payload.
      await import("../../frontend/src/admin.tsx?admin-extra-bad-bootstrap");
    });
    await vi.waitFor(() => expect(document.querySelector(".boot-error")).not.toBeNull());
    expect(document.body.textContent).toContain("X-wing couldn’t start");
    expect(document.querySelector(".boot-error span")?.textContent?.length).toBeGreaterThan(0);
  });
});
