import { act } from "../../frontend/node_modules/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "bun:test";

afterEach(async () => {
  await act(async () => {
    window.__xwingAdminRoot?.unmount();
  });
  window.__xwingAdminRoot = undefined;
  document.body.innerHTML = "";
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

const events = [
  {
    occurred_at: "2026-09-01T10:00:00+00:00",
    username: "alice",
    method: "download",
    path: "/readme.txt",
    details: null,
    status_code: 200,
    duration_ms: 2,
  },
  {
    occurred_at: "2026-09-01T09:59:00+00:00",
    username: "alice",
    method: "delete",
    path: "/old.txt",
    details: null,
    status_code: 200,
    duration_ms: 3,
  },
];

const adminData = {
  "/api/admin/users": { users: [], default: null },
  "/api/admin/metrics": {
    configured_users: 1,
    active_users: 1,
    activity_events: events.length,
    active_window_minutes: 5,
    storage: { files: 2, bytes: 10 },
    trash: { items: 0, bytes: 0 },
  },
  "/api/admin/trash": { transactions: [] },
  "/api/admin/activity": {
    events,
    summary: {
      event_count: events.length,
      active_users: 1,
      by_user: [{ username: "alice", event_count: events.length }],
    },
  },
};

function fetchMock() {
  return async (input) => {
    const path = new URL(String(input), window.location.origin).pathname;
    return {
      ok: true,
      status: 200,
      url: `${window.location.origin}${path}`,
      json: async () => adminData[path] ?? adminData["/api/admin/activity"],
    };
  };
}

describe("admin console announcements and confirm focus", () => {
  beforeEach(() => {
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
    vi.resetModules();
    window.history.replaceState(null, "", "?tab=activity");
    document.body.dataset.authIdleTimeout = "0";
    window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
    window.__xwingAdminRoot?.unmount();
    window.__xwingAdminRoot = undefined;
    document.body.innerHTML = `
      <div id="admin-root"></div>
      <div id="auth-overlay" hidden>
        <h2 id="auth-overlay-title"></h2>
        <p id="auth-overlay-message"></p>
      </div>
      <script id="admin-bootstrap" type="application/json">{"user":"admin","ldapConfigured":false}</script>
    `;
    vi.stubGlobal("fetch", fetchMock());
  });

  async function mount() {
    await import("../../frontend/src/admin.tsx?admin-a11y-regression");
    await vi.waitFor(() => expect(document.querySelector("#activity-filter")).not.toBeNull());
  }

  async function openPurge() {
    const button = [...document.querySelectorAll("button")].find(
      (item) => item.textContent?.trim() === "Purge history",
    );
    await act(async () => {
      button.click();
    });
    await vi.waitFor(() => expect(document.querySelector(".mantine-Modal-content")).not.toBeNull());
  }

  it("announces the loaded view from one status line instead of the whole view", async () => {
    await mount();

    expect(document.querySelector("#admin-view").getAttribute("aria-live")).toBeNull();
    await vi.waitFor(() => {
      const status = document.querySelector("#admin-status");
      expect(status.getAttribute("role")).toBe("status");
      expect(status.textContent).toBe("Activity loaded: 2 events.");
    });
  });

  it("marks the current tab and describes the retention unit", async () => {
    await mount();

    const activeTab = document.querySelector('[role="tab"][aria-selected="true"]');
    expect(activeTab.textContent).toBe("Activity");
    await openPurge();
    const retention = document.querySelector("#audit-retention");
    expect(retention.getAttribute("aria-describedby")).toBe("audit-retention-unit");
    expect(document.querySelector("#audit-retention-unit").textContent.trim()).toBe("days");
  });

  it("opens the destructive confirmation on Cancel", async () => {
    await mount();
    await openPurge();

    await vi.waitFor(() => {
      const dialog = document.querySelector(".mantine-Modal-content");
      expect(dialog.getAttribute("role")).toBe("alertdialog");
    });
    await vi.waitFor(() => expect(document.activeElement?.textContent?.trim()).toBe("Cancel"));
    const confirm = [...document.querySelectorAll(".mantine-Modal-content button")].find(
      (button) => button.textContent?.trim() === "Purge history",
    );
    expect(confirm.dataset.autofocus).toBeUndefined();
  });
});
