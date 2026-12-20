import { act } from "../../frontend/node_modules/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

afterEach(async () => {
  await act(async () => {
    window.__xwingAdminRoot?.unmount();
  });
  window.__xwingAdminRoot = undefined;
  document.body.innerHTML = "";
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

const transactions = [
  { transaction_id: "tx-third", user: "admin", created: "2026-08-01T12:02:00+00:00", size: 10, items: [{ path: "/third.txt", kind: "file", size: 10 }] },
  { transaction_id: "tx-second", user: "admin", created: "2026-08-01T12:01:00+00:00", size: 11, items: [{ path: "/second.txt", kind: "file", size: 11 }] },
  { transaction_id: "tx-first", user: "admin", created: "2026-08-01T12:00:00+00:00", size: 10, items: [{ path: "/first.txt", kind: "file", size: 10 }] },
];

const adminData = {
  "/api/admin/users": { users: [], default: null },
  "/api/admin/metrics": {
    configured_users: 1,
    active_users: 1,
    activity_events: 0,
    active_window_minutes: 5,
    storage: { files: 0, bytes: 0 },
    trash: { items: 3, bytes: 31 },
  },
  "/api/admin/trash": { transactions },
  "/api/admin/activity": {
    events: [],
    summary: { event_count: 0, active_users: 0, by_user: [] },
  },
};

describe("admin trash selection labels", () => {
  beforeEach(() => {
    globalThis.IS_REACT_ACT_ENVIRONMENT = true;
    globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} };
    globalThis.IntersectionObserver = class { observe() {} unobserve() {} disconnect() {} };
    globalThis.requestAnimationFrame = (callback) => setTimeout(() => callback(Date.now()), 0);
    globalThis.cancelAnimationFrame = (handle) => clearTimeout(handle);
    vi.resetModules();
    window.history.replaceState(null, "", "?tab=trash");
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

  it("identifies each trash selection by deleted path", async () => {
    const fetchMock = vi.fn(async (input) => {
      const path = new URL(String(input), window.location.origin).pathname;
      return {
        ok: true,
        status: 200,
        url: `${window.location.origin}${path}`,
        json: async () => adminData[path],
      };
    });
    vi.stubGlobal("fetch", fetchMock);

    await import("../../frontend/src/admin.tsx?admin-trash-labels-regression");
    await vi.waitFor(() =>
      expect(document.querySelectorAll('input[aria-label^="Select trash transaction for"]')).toHaveLength(3),
    );

    expect(
      [...document.querySelectorAll('input[aria-label^="Select trash transaction for"]')].map((input) =>
        input.getAttribute("aria-label"),
      ),
    ).toEqual([
      "Select trash transaction for /third.txt",
      "Select trash transaction for /second.txt",
      "Select trash transaction for /first.txt",
    ]);
  });
});
