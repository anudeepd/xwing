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

const emptyActivity = {
  events: [],
  summary: { event_count: 0, active_users: 0, by_user: [] },
};

const adminData = {
  "/api/admin/users": { users: [], default: null },
  "/api/admin/metrics": {
    configured_users: 0,
    active_users: 0,
    activity_events: 0,
    active_window_minutes: 5,
    storage: { files: 0, bytes: 0 },
    trash: { items: 0, bytes: 0 },
  },
  "/api/admin/trash": { transactions: [] },
  "/api/admin/activity": emptyActivity,
};

function fetchMock(purge) {
  return async (input, init) => {
    const path = new URL(String(input), window.location.origin).pathname;
    const url = `${window.location.origin}${path}`;
    if (init?.method === "DELETE") {
      const result = await purge();
      if (result instanceof Error) throw result;
      return { ok: true, status: 200, url, json: async () => result };
    }
    const body = adminData[path] ?? emptyActivity;
    return { ok: true, status: 200, url, json: async () => body };
  };
}

describe("admin toast shape", () => {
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

  async function purge(handler) {
    vi.stubGlobal("fetch", fetchMock(handler));
    await import("../../frontend/src/admin.tsx?admin-toast-regression");
    await vi.waitFor(() => expect(document.querySelector("#activity-filter")).not.toBeNull());

    const open = [...document.querySelectorAll("button")].find(
      (button) => button.textContent?.trim() === "Purge history",
    );
    await act(async () => open.click());
    await vi.waitFor(() => expect(document.querySelector(".mantine-Modal-content")).not.toBeNull());
    const confirm = [...document.querySelectorAll(".mantine-Modal-content button")].find(
      (button) => button.textContent?.trim() === "Purge history",
    );
    await act(async () => confirm.click());
    await vi.waitFor(() => expect(document.querySelector(".xw-toast")).not.toBeNull());
    return [...document.querySelectorAll(".xw-toast")].at(-1);
  }

  it("renders the purge result with a success tone and close control", async () => {
    const toast = await purge(async () => ({ deleted: 0, older_than_days: 36500 }));

    expect(toast.classList.contains("xw-toast--success")).toBe(true);
    expect(toast.getAttribute("role")).toBe("status");
    expect(toast.textContent).toContain("Purged 0 audit events.");
    expect(toast.querySelector(".xw-toast-icon svg")).not.toBeNull();
    expect(toast.querySelector('button[aria-label="Dismiss"]')).not.toBeNull();
    const timer = toast.querySelector(".xw-toast-timer");
    expect(timer).not.toBeNull();
    expect(timer.style.animationDuration).toBe("4000ms");

    await act(async () => {
      toast.dispatchEvent(new FocusEvent("focusin", { bubbles: true }));
    });
    expect(timer.style.animationPlayState).toBe("paused");
    await act(async () => {
      toast.dispatchEvent(
        new FocusEvent("focusout", { bubbles: true, relatedTarget: document.body }),
      );
    });
    expect(timer.style.animationPlayState).toBe("running");
  });

  it("announces a failed purge as an alert carrying the danger tone", async () => {
    const toast = await purge(async () => new Error("Purge failed"));

    expect(toast.classList.contains("xw-toast--danger")).toBe(true);
    expect(toast.getAttribute("role")).toBe("alert");
    expect(toast.textContent).toContain("Purge failed");
    expect(toast.querySelector(".xw-toast-icon svg")).not.toBeNull();
    expect(toast.querySelector(".xw-toast-timer")).toBeNull();
  });
});
