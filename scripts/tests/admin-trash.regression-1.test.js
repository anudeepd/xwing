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
  {
    transaction_id: "tx-third",
    user: "admin",
    created: "2026-08-01T12:02:00+00:00",
    size: 10,
    items: [{ path: "/third.txt", kind: "file", size: 10 }],
  },
  {
    transaction_id: "tx-second",
    user: "admin",
    created: "2026-08-01T12:01:00+00:00",
    size: 11,
    items: [{ path: "/second.txt", kind: "file", size: 11 }],
  },
  {
    transaction_id: "tx-first",
    user: "admin",
    created: "2026-08-01T12:00:00+00:00",
    size: 10,
    items: [{ path: "/first.txt", kind: "file", size: 10 }],
  },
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

  it("range-selects rows when shift-clicking a dispatched selection-cell checkbox", async () => {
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

    await import("../../frontend/src/admin.tsx?admin-trash-range-regression");
    await vi.waitFor(() =>
      expect(
        document.querySelectorAll('input[aria-label^="Select trash transaction for"]'),
      ).toHaveLength(3),
    );
    const firstRow = document.querySelector("tbody tr[data-row-index]");
    const firstPath = [...firstRow.querySelectorAll("td")].find((cell) =>
      cell.textContent.includes("/third.txt"),
    );
    await act(async () => {
      firstPath.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true }));
    });
    await vi.waitFor(() => expect(document.body.textContent).toContain("· 1 selected"));

    const lastCheckbox = document.querySelector(
      'input[aria-label="Select trash transaction for /first.txt"]',
    );
    await act(async () => {
      lastCheckbox.dispatchEvent(
        new MouseEvent("click", { bubbles: true, cancelable: true, shiftKey: true }),
      );
    });
    await vi.waitFor(() => expect(document.body.textContent).toContain("· 3 selected"));
    expect(
      [...document.querySelectorAll('input[aria-label^="Select trash transaction for"]')].map(
        (input) => input.checked,
      ),
    ).toEqual([true, true, true]);
  });

  it("range-selects rows from an ordinary checkbox selection", async () => {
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

    await import("../../frontend/src/admin.tsx?admin-trash-checkbox-anchor-regression");
    await vi.waitFor(() =>
      expect(
        document.querySelectorAll('input[aria-label^="Select trash transaction for"]'),
      ).toHaveLength(3),
    );
    const firstCheckbox = document.querySelector(
      'input[aria-label="Select trash transaction for /third.txt"]',
    );
    await act(async () => {
      firstCheckbox.click();
    });
    await vi.waitFor(() => expect(document.body.textContent).toContain("· 1 selected"));

    const lastCheckbox = document.querySelector(
      'input[aria-label="Select trash transaction for /first.txt"]',
    );
    await act(async () => {
      lastCheckbox.dispatchEvent(
        new MouseEvent("click", { bubbles: true, cancelable: true, shiftKey: true }),
      );
    });
    await vi.waitFor(() => expect(document.body.textContent).toContain("· 3 selected"));
    expect(
      [...document.querySelectorAll('input[aria-label^="Select trash transaction for"]')].map(
        (input) => input.checked,
      ),
    ).toEqual([true, true, true]);
  });

  it("preserves the anchor across shift-keyboard range selections", async () => {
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

    await import("../../frontend/src/admin.tsx?admin-trash-keyboard-anchor-regression");
    await vi.waitFor(() =>
      expect(document.querySelectorAll("tbody tr[data-row-index]")).toHaveLength(3),
    );
    const rows = [...document.querySelectorAll("tbody tr[data-row-index]")];
    rows[0].focus();
    await act(async () => {
      rows[0].dispatchEvent(
        new KeyboardEvent("keydown", {
          key: "ArrowDown",
          shiftKey: true,
          bubbles: true,
          cancelable: true,
        }),
      );
    });
    await vi.waitFor(() => expect(document.body.textContent).toContain("· 2 selected"));
    await vi.waitFor(() => expect(document.activeElement).toBe(rows[1]));

    await act(async () => {
      document.activeElement.dispatchEvent(
        new KeyboardEvent("keydown", {
          key: "ArrowDown",
          shiftKey: true,
          bubbles: true,
          cancelable: true,
        }),
      );
    });
    await vi.waitFor(() => expect(document.body.textContent).toContain("· 3 selected"));
  });

  it("selects mobile trash rows and keeps row actions from toggling selection", async () => {
    window.matchMedia = (query) => ({
      matches: query.includes("max-width"),
      addEventListener() {},
      removeEventListener() {},
    });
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

    await import("../../frontend/src/admin.tsx?admin-trash-mobile-guard-regression");
    await vi.waitFor(() => expect(document.querySelector(".xw-mobile-trash-list")).not.toBeNull());
    const rows = [...document.querySelectorAll(".xw-mobile-trash-row")];
    expect(rows).toHaveLength(3);

    const checkbox = rows[0].querySelector('input[type="checkbox"]');
    await act(async () => {
      checkbox.click();
    });
    await vi.waitFor(() => expect(document.body.textContent).toContain("· 1 selected"));

    const menuButton = rows[1].querySelector('button[aria-label^="Actions for trash deleted by"]');
    const menuClick = new MouseEvent("click", { bubbles: true, cancelable: true });
    menuClick.preventDefault();
    await act(async () => {
      menuButton.dispatchEvent(menuClick);
    });
    expect(document.body.textContent).toContain("· 1 selected");

    const rowClick = new MouseEvent("click", { bubbles: true, cancelable: true });
    await act(async () => {
      rows[1].dispatchEvent(rowClick);
    });
    await vi.waitFor(() => expect(document.body.textContent).toContain("· 2 selected"));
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
      expect(
        document.querySelectorAll('input[aria-label^="Select trash transaction for"]'),
      ).toHaveLength(3),
    );

    expect(
      [...document.querySelectorAll('input[aria-label^="Select trash transaction for"]')].map(
        (input) => input.getAttribute("aria-label"),
      ),
    ).toEqual([
      "Select trash transaction for /third.txt",
      "Select trash transaction for /second.txt",
      "Select trash transaction for /first.txt",
    ]);
  });
});
