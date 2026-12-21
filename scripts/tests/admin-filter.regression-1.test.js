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

const adminData = {
  "/api/admin/users": { users: [], default: null },
  "/api/admin/metrics": {
    configured_users: 1,
    active_users: 1,
    activity_events: 1,
    active_window_minutes: 5,
    storage: { files: 0, bytes: 0 },
    trash: { items: 0, bytes: 0 },
  },
  "/api/admin/trash": { transactions: [] },
  "/api/admin/activity": {
    events: [],
    summary: { event_count: 0, active_users: 0, by_user: [] },
  },
};

function setInputValue(input, value) {
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value").set.call(input, value);
  input.dispatchEvent(new Event("input", { bubbles: true }));
}

describe("admin activity filters", () => {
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
  });

  it("keeps filters mounted with an error and retries after a failed filter query", async () => {
    const events = [
      {
        occurred_at: "2026-08-02T10:00:00+00:00",
        username: "alice",
        method: "upload",
        path: "/after-retry.txt",
        details: JSON.stringify({ bytes: 2048 }),
        status_code: 200,
        duration_ms: 1,
      },
    ];
    let failFilter = true;
    const fetchMock = vi.fn(async (input) => {
      const url = new URL(String(input), window.location.origin);
      const username = url.searchParams.get("username");
      if (url.pathname === "/api/admin/activity" && username === "broken") {
        if (failFilter) {
          return {
            ok: false,
            status: 500,
            url: url.href,
            json: async () => ({ detail: "Filter request failed" }),
          };
        }
        return {
          ok: true,
          status: 200,
          url: url.href,
          json: async () => ({
            events,
            summary: { event_count: events.length, active_users: 1, by_user: [] },
          }),
        };
      }
      return {
        ok: true,
        status: 200,
        url: url.href,
        json: async () => adminData[url.pathname] ?? adminData["/api/admin/activity"],
      };
    });
    vi.stubGlobal("fetch", fetchMock);

    await import("../../frontend/src/admin.tsx?admin-filter-failure-regression");
    await vi.waitFor(() => expect(document.getElementById("activity-filter")).not.toBeNull());
    await act(async () => {
      setInputValue(document.getElementById("activity-user"), "broken");
    });
    await act(async () => {
      document
        .getElementById("activity-filter")
        .dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    });

    const alert = await vi.waitFor(
      () => {
        const node = document.querySelector(".xw-danger-alert");
        expect(node).not.toBeNull();
        return node;
      },
      { timeout: 5000 },
    );
    expect(alert.textContent).toContain("Filter request failed");
    expect(document.getElementById("activity-filter")).not.toBeNull();
    expect(document.getElementById("activity-user").value).toBe("broken");
    expect(document.querySelector(".xw-table-shell")).not.toBeNull();

    failFilter = false;
    const retry = [...alert.querySelectorAll("button")].find(
      (button) => button.textContent?.trim() === "Retry",
    );
    await act(async () => {
      retry.click();
    });
    await vi.waitFor(() => expect(document.querySelector(".xw-danger-alert")).toBeNull(), {
      timeout: 5000,
    });
    await vi.waitFor(() =>
      expect(document.querySelector(".xw-action-chip")?.textContent).toBe("Uploaded"),
    );
  });

  it("preserves username and date filters after refresh", async () => {
    const fetchMock = vi.fn(async (input) => {
      const path = new URL(String(input), window.location.origin).pathname;
      return {
        ok: true,
        status: 200,
        url: `${window.location.origin}${path}`,
        json: async () => adminData[path] || adminData["/api/admin/activity"],
      };
    });
    vi.stubGlobal("fetch", fetchMock);

    await import("../../frontend/src/admin.tsx?admin-filter-regression");
    await vi.waitFor(() => expect(document.getElementById("activity-filter")).not.toBeNull());

    const username = document.getElementById("activity-user");
    const since = document.getElementById("activity-since");
    await act(async () => {
      setInputValue(username, "admin");
      setInputValue(since, "2026-08-01");
    });
    await act(async () => {
      document
        .getElementById("activity-filter")
        .dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    });

    await vi.waitFor(() =>
      expect(fetchMock).toHaveBeenCalledWith(
        expect.stringContaining("username=admin"),
        expect.objectContaining({ credentials: "same-origin" }),
      ),
    );
    await vi.waitFor(() => {
      expect(fetchMock.mock.calls.some(([url]) => String(url).includes("since=2026-08-01"))).toBe(
        true,
      );
      expect(document.getElementById("activity-user").value).toBe("admin");
      expect(document.getElementById("activity-since").value).toBe("2026-08-01");
    });
  });
});
