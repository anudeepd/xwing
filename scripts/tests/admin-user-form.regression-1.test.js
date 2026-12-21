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

const alice = { username: "alice", permissions: { read: true, write: false, delete: false } };

function routeMock({ save = async () => ({ user: alice }) } = {}) {
  const calls = [];
  const mock = vi.fn(async (input, init) => {
    const path = new URL(String(input), window.location.origin).pathname;
    const method = init?.method || "GET";
    calls.push(`${method} ${path}`);
    if (method === "POST" && path === "/api/admin/users") {
      const result = await save(JSON.parse(String(init?.body)));
      if (result.error) {
        return {
          ok: false,
          status: 400,
          url: `${window.location.origin}${path}`,
          json: async () => ({ detail: result.error }),
        };
      }
      return {
        ok: true,
        status: 200,
        url: `${window.location.origin}${path}`,
        json: async () => ({ restart_required: false, users: [alice, result.user] }),
      };
    }
    const payload =
      path === "/api/admin/users"
        ? { users: [alice], default: null }
        : path === "/api/admin/trash"
          ? { transactions: [] }
          : path === "/api/admin/metrics"
            ? {
                configured_users: 1,
                active_users: 1,
                activity_events: 0,
                active_window_minutes: 5,
                storage: { files: 1, bytes: 3 },
                trash: { items: 0, bytes: 0 },
              }
            : { events: [], summary: { event_count: 0, active_users: 0, by_user: [] } };
    return {
      ok: true,
      status: 200,
      url: `${window.location.origin}${path}`,
      json: async () => payload,
    };
  });
  return { mock, calls };
}

function setInputValue(input, value) {
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value").set.call(input, value);
  input.dispatchEvent(new Event("input", { bubbles: true }));
}

describe("admin user form errors", () => {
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
    window.history.replaceState(null, "", "?tab=users");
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

  async function mount({ save } = {}) {
    const { mock, calls } = routeMock({ ...(save ? { save } : {}) });
    vi.stubGlobal("fetch", mock);
    await import("../../frontend/src/admin.tsx?admin-user-form-regression");
    await vi.waitFor(() => expect(document.querySelector("#user-form")).not.toBeNull());
    return calls;
  }

  async function submit(username) {
    const form = document.querySelector("#user-form");
    const input = document.querySelector("#username");
    await act(async () => {
      setInputValue(input, username);
    });
    await act(async () => {
      form.dispatchEvent(new Event("submit", { cancelable: true, bubbles: true }));
    });
    return { form, error: document.querySelector("#user-form-error"), input };
  }

  it("explains a rejected username on the field and skips the request", async () => {
    const calls = await mount();
    const { error, input } = await submit("   ");

    await vi.waitFor(() => expect(error.textContent).toBe("Enter a username."));
    expect(error.hidden).toBe(false);
    expect(error.getAttribute("role")).toBe("alert");
    expect(error.getAttribute("aria-live")).toBe("polite");
    expect(input.getAttribute("aria-invalid")).toBe("true");
    expect(input.getAttribute("aria-describedby")).toBe("user-form-error");
    expect(document.activeElement).toBe(input);
    expect(calls.filter((call) => call.startsWith("POST"))).toHaveLength(0);
  });

  it("rejects a slash before the request is sent", async () => {
    const calls = await mount();
    const { error } = await submit("alice/bob");

    await vi.waitFor(() => expect(error.textContent).toBe("A username cannot contain a slash."));
    expect(calls.filter((call) => call.startsWith("POST"))).toHaveLength(0);
  });

  it("shows a server rejection inline instead of only in the toast", async () => {
    await mount({ save: async () => ({ error: "Invalid username" }) });
    const { error, input } = await submit("Acme\\alice.");

    await vi.waitFor(() => expect(error.textContent).toBe("Invalid username"));
    expect(error.hidden).toBe(false);
    expect(input.getAttribute("aria-invalid")).toBe("true");
    expect(document.querySelector(".xw-toast")).toBeNull();
  });

  it("keeps a newer draft when an earlier save finishes", async () => {
    let release;
    const gate = new Promise((resolve) => {
      release = resolve;
    });
    const calls = await mount({
      save: async () => {
        await gate;
        return {
          user: { username: "bob", permissions: { read: true, write: false, delete: false } },
        };
      },
    });
    await submit("bob");
    await vi.waitFor(() => expect(calls.some((call) => call.startsWith("POST"))).toBe(true));

    const edit = [...document.querySelectorAll("button")].find(
      (button) => button.textContent?.trim() === "Edit",
    );
    await act(async () => {
      edit.click();
    });
    expect(document.getElementById("user-form").getAttribute("aria-label")).toBe(
      "Edit user: alice",
    );
    expect(document.getElementById("username").value).toBe("alice");

    await act(async () => {
      release();
      await gate;
    });
    await vi.waitFor(() =>
      expect(document.querySelector(".xw-toast")?.textContent).toContain("Saved bob"),
    );
    expect(document.getElementById("user-form").getAttribute("aria-label")).toBe(
      "Edit user: alice",
    );
    expect(document.getElementById("username").value).toBe("alice");
  });

  it("saves a valid username and clears the message", async () => {
    const calls = await mount({
      save: async () => ({
        user: { username: "bob", permissions: { read: true, write: false, delete: false } },
      }),
    });
    const { input, form } = await submit("bob");

    await vi.waitFor(() =>
      expect(calls.some((call) => call === "POST /api/admin/users")).toBe(true),
    );
    await vi.waitFor(() => expect(form.querySelector("#username").value).toBe(""));
    expect(document.querySelector("#user-form-error")).toBeNull();
    expect(input.hasAttribute("aria-invalid")).toBe(false);
    expect(input.getAttribute("aria-describedby")).toBeNull();
    await vi.waitFor(() =>
      expect(document.querySelector(".xw-toast")?.textContent).toContain("Saved bob"),
    );
  });
});
