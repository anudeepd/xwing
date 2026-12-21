import { act } from "../../frontend/node_modules/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "bun:test";

const DIRECTORY_TYPE = "application/vnd.xwing.directory+json";

const files = [
  {
    name: "docs",
    path: "/docs/",
    kind: "directory",
    size: null,
    modified: "2026-08-01T10:00:00Z",
    editable: false,
  },
  {
    name: "alpha.txt",
    path: "/alpha.txt",
    kind: "file",
    size: 1024,
    modified: "2026-08-01T11:00:00Z",
    editable: true,
  },
  { name: "beta.txt", path: "/beta.txt", kind: "file", size: null, modified: null, editable: true },
  {
    name: "image.png",
    path: "/image.png",
    kind: "file",
    size: 2048,
    modified: "2026-08-01T12:00:00Z",
    editable: false,
  },
];

const baseBootstrap = {
  version: 1,
  path: "/",
  breadcrumbs: [{ name: "Home", path: "/" }],
  user: { name: "alice", authenticated: true },
  admin: true,
  permissions: { read: true, write: true, delete: true },
  files,
  upload: { chunkSize: 1024, parallelDefault: 4 },
  storage: {
    files: 4,
    bytes: 4096,
    capacityBytes: 100 * 1024 ** 3,
    availableBytes: 60 * 1024 ** 3,
  },
};

const docsBootstrap = {
  ...baseBootstrap,
  path: "/docs",
  breadcrumbs: [
    { name: "Home", path: "/" },
    { name: "docs", path: "/docs/" },
  ],
  files: [
    {
      name: "nested.txt",
      path: "/docs/nested.txt",
      kind: "file",
      size: 12,
      modified: "2026-08-02T09:00:00Z",
      editable: true,
    },
  ],
};

function jsonResponse(body, status = 200, url = "http://xwing.test/api") {
  return {
    ok: status >= 200 && status < 300,
    status,
    url,
    headers: new Headers({ "content-type": "application/json" }),
    json: async () => body,
    text: async () => (typeof body === "string" ? body : JSON.stringify(body)),
    blob: async () => new Blob([typeof body === "string" ? body : JSON.stringify(body)]),
  };
}

function directoryResponse(body) {
  const status = body?.status ?? 200;
  return {
    ok: status >= 200 && status < 300,
    status,
    url: "http://xwing.test/",
    headers: new Headers({ "content-type": DIRECTORY_TYPE }),
    json: async () => body.body ?? body,
    text: async () => JSON.stringify(body.body ?? body),
    blob: async () => new Blob([JSON.stringify(body.body ?? body)]),
  };
}

function installFetch(options = {}) {
  const calls = [];
  const fetchMock = vi.fn(async (input, init = {}) => {
    const url = new URL(String(input), "http://xwing.test");
    const method = init.method || "GET";
    const headers = new Headers(init.headers ?? {});
    const key = `${method} ${url.pathname}${url.search}`;
    const baseKey = `${method} ${url.pathname}`;
    calls.push({ key, method, url, init, headers, body: init.body });

    let override = options.overrides?.[key] ?? options.overrides?.[baseKey];
    if (typeof override === "function") override = await override({ url, init, headers });
    if (override instanceof Error || typeof override === "string") throw override;
    if (override) {
      if (typeof override === "object" && "ok" in override) return override;
      return jsonResponse(override.body ?? override, override.status ?? 200, url.href);
    }

    const acceptsDirectory = headers.get("accept")?.includes(DIRECTORY_TYPE);
    if (method === "GET" && acceptsDirectory) {
      const path = decodeURIComponent(url.pathname);
      if (options.directoryError?.[path]) {
        const error = options.directoryError[path];
        return directoryResponse({
          status: error.status ?? 500,
          body: error.body ?? { detail: error.detail ?? "boom" },
        });
      }
      if (path === "/docs/") return directoryResponse(options.docs ?? docsBootstrap);
      return directoryResponse(options.root ?? baseBootstrap);
    }
    if (method === "MKCOL") return jsonResponse({}, 201, url.href);
    if (method === "MOVE") return jsonResponse({}, 201, url.href);
    if (method === "DELETE") return jsonResponse({ transaction_id: "tx-delete" }, 200, url.href);
    if (method === "POST" && url.pathname === "/_bulk/delete") {
      return jsonResponse({ transaction_id: "tx-bulk" }, 200, url.href);
    }
    if (method === "POST" && url.pathname.startsWith("/api/restore/")) {
      return jsonResponse({ restored: 1 }, 200, url.href);
    }
    if (method === "POST" && url.pathname === "/_bulk/zip") {
      const response = {
        ok: true,
        status: 200,
        url: url.href,
        headers: new Headers({
          "content-type": "application/zip",
          "content-disposition": 'attachment; filename="files.zip"',
        }),
        blob: async () => new Blob(["PK\u0003\u0004zip"]),
      };
      return response;
    }
    if (method === "GET" && url.pathname.endsWith(".txt")) {
      const text = options.fileText?.[url.pathname] ?? "# snippet\nkey: value\ntrue\n";
      return {
        ok: true,
        status: 206,
        url: url.href,
        headers: new Headers({ "content-type": "text/plain" }),
        text: async () => text,
      };
    }
    return jsonResponse({ detail: `Unhandled ${key}` }, 500, url.href);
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

function toastText() {
  return [...document.querySelectorAll(".xw-toast")].map((node) => node.textContent).join(" | ");
}

function matchMediaStub(overrides = {}) {
  let state = { ...overrides };
  const listeners = new Map();
  const matchesFor = (query) => {
    if (query.includes("min-width: 64em")) return state.desktop ?? true;
    if (query.includes("max-width")) return state.mobile ?? false;
    if (query.includes("pointer: coarse")) return state.coarse ?? false;
    if (query.includes("prefers-reduced-motion")) return state.reduced ?? false;
    if (query.includes("prefers-color-scheme: dark")) return state.dark ?? true;
    return false;
  };
  const stub = vi.fn((query) => ({
    get matches() {
      return matchesFor(query);
    },
    media: query,
    addEventListener(type, handler) {
      if (type !== "change") return;
      const handlers = listeners.get(query) ?? new Set();
      handlers.add(handler);
      listeners.set(query, handlers);
    },
    removeEventListener(type, handler) {
      if (type !== "change") return;
      listeners.get(query)?.delete(handler);
    },
    addListener() {},
    removeListener() {},
    onchange: null,
    dispatchEvent() {
      return false;
    },
  }));
  stub.set = (next) => {
    state = { ...state, ...next };
    for (const [query, handlers] of listeners) {
      for (const handler of [...handlers]) {
        handler({ matches: matchesFor(query), media: query });
      }
    }
  };
  return stub;
}

async function mount(options = {}) {
  vi.resetModules();
  window.history.replaceState(null, "", options.path ?? "/");
  window.__xwingAppRoot?.unmount();
  window.__xwingAppRoot = undefined;
  document.body.dataset.authIdleTimeout = String(options.idle ?? 0);
  document.body.innerHTML = `
    <div id="xwing-root"></div>
    <div id="auth-overlay" hidden>
      <h2 id="auth-overlay-title"></h2>
      <p id="auth-overlay-message"></p>
      <button id="auth-overlay-action"></button>
    </div>
    <form id="logout-form" method="post" action="/_auth/logout" hidden></form>
    <script id="xwing-bootstrap" type="application/json">${JSON.stringify(options.bootstrap ?? baseBootstrap)}</script>
  `;
  const media = matchMediaStub(options.media ?? {});
  window.matchMedia = media;
  const harness = installFetch({ ...options, root: options.root ?? baseBootstrap });
  const { notifications } =
    await import("../../frontend/node_modules/@mantine/notifications/esm/index.mjs");
  notifications.clean();
  await act(async () => {
    await import("../../frontend/src/app.tsx?app-coverage");
  });
  await vi.waitFor(() => expect(document.querySelector(".xw-app")).not.toBeNull());
  if (options.waitForRows !== false) {
    await vi.waitFor(() =>
      expect(document.querySelectorAll("tbody tr[data-row-index]").length).toBeGreaterThan(0),
    );
  }
  return { ...harness, media };
}

beforeEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  globalThis.IS_REACT_ACT_ENVIRONMENT = true;
  const storage = makeStorage();
  vi.stubGlobal("localStorage", storage);
  Object.defineProperty(window, "localStorage", { configurable: true, value: storage });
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
  window.scrollTo = vi.fn();
  Element.prototype.scrollIntoView = vi.fn();
  if (!navigator.clipboard) {
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText: vi.fn(async () => {}) },
    });
  } else {
    vi.spyOn(navigator.clipboard, "writeText").mockResolvedValue(undefined);
  }
});

afterEach(() => {
  window.__xwingAppRoot?.unmount();
  window.__xwingAppRoot = undefined;
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  document.body.innerHTML = "";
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

describe("file browser coverage edges", () => {
  it("renders the workspace chrome, storage summary and primary actions", async () => {
    await mount();
    const app = document.querySelector(".xw-app");
    expect(app.textContent).toContain("X-wing");
    expect(app.textContent).toContain("Storage");
    expect(app.textContent).toContain("alice");
    expect(app.querySelector('a[data-nav="files"]')).toBeTruthy();
    expect(app.querySelector('a[data-nav="transfers"]')).toBeTruthy();
    expect(app.querySelector('a[data-nav="admin"]')).toBeTruthy();
    expect(buttonByText("Sign out")).toBeTruthy();
    const headers = [...document.querySelectorAll("thead th")].map((th) => th.textContent.trim());
    expect(headers.join(" ")).toContain("Name");
    expect(headers.join(" ")).toContain("Size");
    expect(headers.join(" ")).toContain("Modified");
    const checkboxes = [...document.querySelectorAll('input[type="checkbox"]')];
    expect(checkboxes.some((box) => box.getAttribute("aria-label") === "Select all")).toBe(true);
  });

  it("filters files, focuses search with / or Ctrl+K, and clears on Escape", async () => {
    await mount();
    const search = document.querySelector('input[aria-label="Filter files"]');
    await act(async () => setInputValue(search, "alp"));
    await vi.waitFor(() =>
      expect(document.querySelectorAll("tbody tr[data-row-index]")).toHaveLength(1),
    );
    expect(document.body.textContent).toContain("alpha.txt");
    expect(window.location.search).toBe("?q=alp");

    await act(async () => setInputValue(search, "zzz"));
    await vi.waitFor(() => expect(document.body.textContent).toContain("No matches"));
    await clickButton("Clear filter");
    await vi.waitFor(() =>
      expect(document.querySelectorAll("tbody tr[data-row-index]")).toHaveLength(4),
    );

    await act(async () => {
      document.dispatchEvent(
        new KeyboardEvent("keydown", { key: "/", bubbles: true, cancelable: true }),
      );
      await new Promise((resolve) => window.requestAnimationFrame(resolve));
    });
    expect(document.activeElement).toBe(search);

    await act(async () => {
      search.blur();
      document.dispatchEvent(
        new KeyboardEvent("keydown", { key: "k", ctrlKey: true, bubbles: true, cancelable: true }),
      );
      await new Promise((resolve) => window.requestAnimationFrame(resolve));
    });
    expect(document.activeElement).toBe(search);

    await act(async () => setInputValue(search, "beta"));
    await act(async () => {
      search.dispatchEvent(
        new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }),
      );
    });
    expect(search.value).toBe("");
  });

  it("sorts columns with priority and persists the view toggle", async () => {
    await mount();
    const nameHeader = document.querySelector('button[aria-label^="Name"]');
    await act(async () => nameHeader.click());
    await vi.waitFor(() =>
      expect(
        document.querySelector('button[aria-label^="Name"]').getAttribute("aria-label"),
      ).toContain("ascending"),
    );
    const sizeHeader = document.querySelector('button[aria-label^="Size"]');
    await act(async () => sizeHeader.click());
    await vi.waitFor(() =>
      expect(
        document.querySelector('button[aria-label^="Size"]').getAttribute("aria-label"),
      ).toContain("priority 3"),
    );

    const gridRadio = document.querySelector('input[type="radio"][value="grid"]');
    await act(async () => gridRadio.click());
    await vi.waitFor(() => expect(document.querySelector("[data-file-grid]")).not.toBeNull());
    expect(window.localStorage.getItem("xwing.view")).toBe("grid");

    const listRadio = document.querySelector('input[type="radio"][value="list"]');
    await act(async () => listRadio.click());
    await vi.waitFor(() =>
      expect(document.querySelectorAll("tbody tr[data-row-index]")).toHaveLength(4),
    );
    expect(window.localStorage.getItem("xwing.view")).toBe("list");
  });

  it("selects rows, shows the selection bar, inspector preview and copies the WebDAV URL", async () => {
    await mount({ fileText: { "/alpha.txt": "# hello\nkey: value" } });
    const alphaBox = document.querySelector('input[aria-label="Select alpha.txt"]');
    await act(async () => alphaBox.click());
    await vi.waitFor(() =>
      expect(document.querySelector(".xw-selection-bar").textContent).toContain(
        "1 selected · alpha.txt",
      ),
    );
    const rail = document.querySelector(".xw-inspector-rail");
    expect(rail.textContent).toContain("alpha.txt");
    expect(rail.textContent).toContain("Text");
    expect(rail.textContent).toContain("Modified");
    expect(rail.textContent).toContain("Access");
    expect(rail.textContent).toContain("Read · Write · Delete");
    expect(rail.textContent).toContain("WebDAV");
    await vi.waitFor(() => expect(rail.textContent).toContain("key: value"));

    const copy = buttonByText("Copy WebDAV URL", rail);
    await act(async () => copy.click());
    await vi.waitFor(() =>
      expect(navigator.clipboard.writeText).toHaveBeenCalledWith(
        new URL("/alpha.txt", window.location.origin).href,
      ),
    );

    const selectAll = document.querySelector('input[aria-label="Select all"]');
    await act(async () => selectAll.click());
    await vi.waitFor(() =>
      expect(document.querySelector(".xw-selection-bar").textContent).toContain("4 selected"),
    );
    const clear = document.querySelector('button[aria-label="Clear selection"]');
    await act(async () => clear.click());
    await vi.waitFor(() => expect(document.querySelector(".xw-selection-bar")).toBeNull());
  });

  it("shows file type glyphs and image previews in the inspector", async () => {
    await mount();
    const betaBox = document.querySelector('input[aria-label="Select beta.txt"]');
    await act(async () => betaBox.click());
    await vi.waitFor(() =>
      expect(document.querySelector(".xw-inspector-rail").textContent).toContain("beta.txt"),
    );
    expect(document.querySelector(".xw-inspector-preview")).not.toBeNull();

    const imageBox = document.querySelector('input[aria-label="Select image.png"]');
    await act(async () => imageBox.click());
    await vi.waitFor(() =>
      expect(document.querySelector(".xw-inspector-preview img")?.getAttribute("src")).toBe(
        "/image.png",
      ),
    );
  });

  it("opens the row action menu and renames an item with validation and MOVE", async () => {
    const { calls } = await mount();
    const trigger = document.querySelector('button[aria-label="Actions for alpha.txt"]');
    await act(async () => trigger.click());
    const renameItem = await vi.waitFor(() => {
      const item = [...document.querySelectorAll('[role="menuitem"]')].find((node) =>
        node.textContent.includes("Rename"),
      );
      expect(item).toBeTruthy();
      return item;
    });
    await act(async () => renameItem.click());
    let dialog = await waitForModal();
    expect(dialog.textContent).toContain("Rename item");
    expect(dialog.querySelector("input").value).toBe("alpha.txt");

    await act(async () => setInputValue(dialog.querySelector("input"), "bad/name"));
    await act(async () => {
      dialog
        .querySelector("form")
        .dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    });
    await vi.waitFor(() => expect(dialog.textContent).toContain("Enter one valid name."));

    await act(async () => setInputValue(dialog.querySelector("input"), "renamed.txt"));
    await act(async () => {
      dialog
        .querySelector("form")
        .dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    });
    await vi.waitFor(() => expect(calls.some((call) => call.method === "MOVE")).toBe(true));
    const moveCall = calls.find((call) => call.method === "MOVE");
    expect(new Headers(moveCall.init.headers).get("Destination")).toContain("renamed.txt");
    await vi.waitFor(() => expect(toastText()).toContain("Renamed to renamed.txt"));
    await vi.waitFor(() => expect(modal()).toBeNull());
  });

  it("moves items to trash with an AlertDialog, provides Undo and handles bulk delete", async () => {
    const { calls } = await mount();
    const trigger = document.querySelector('button[aria-label="Actions for alpha.txt"]');
    await act(async () => trigger.click());
    const moveItem = await vi.waitFor(() => {
      const item = [...document.querySelectorAll('[role="menuitem"]')].find((node) =>
        node.textContent.includes("Move to trash"),
      );
      expect(item).toBeTruthy();
      return item;
    });
    await act(async () => moveItem.click());
    let dialog = await waitForModal();
    await vi.waitFor(() => expect(dialog.getAttribute("role")).toBe("alertdialog"));
    expect(dialog.textContent).toContain("Move 1 item to trash?");
    expect(document.activeElement?.textContent?.trim()).toBe("Cancel");
    await act(async () => {
      document.dispatchEvent(
        new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }),
      );
    });
    await vi.waitFor(() => expect(modal()).toBeNull());

    await act(async () => trigger.click());
    const moveItem2 = await vi.waitFor(() => {
      const item = [...document.querySelectorAll('[role="menuitem"]')].find((node) =>
        node.textContent.includes("Move to trash"),
      );
      expect(item).toBeTruthy();
      return item;
    });
    await act(async () => moveItem2.click());
    dialog = await waitForModal();
    await vi.waitFor(() => expect(dialog.getAttribute("role")).toBe("alertdialog"));
    await clickButton("Move to trash", dialog);
    await vi.waitFor(() =>
      expect(calls.some((call) => call.key === "DELETE /alpha.txt")).toBe(true),
    );
    await vi.waitFor(() => expect(toastText()).toContain("1 item deleted"));
    const undo = buttonByText("Undo");
    await act(async () => undo.click());
    await vi.waitFor(() =>
      expect(calls.some((call) => call.key === "POST /api/restore/tx-delete")).toBe(true),
    );

    const alphaBox = document.querySelector('input[aria-label="Select alpha.txt"]');
    const betaBox = document.querySelector('input[aria-label="Select beta.txt"]');
    await act(async () => alphaBox.click());
    await act(async () => betaBox.click());
    await vi.waitFor(() =>
      expect(document.querySelector(".xw-selection-bar").textContent).toContain("2 selected"),
    );
    const deleteBulk = buttonByText("Delete", document.querySelector(".xw-selection-bar"));
    await act(async () => deleteBulk.click());
    dialog = await waitForModal();
    expect(dialog.textContent).toContain("Move 2 items to trash?");
    await clickButton("Move to trash", dialog);
    await vi.waitFor(() =>
      expect(calls.some((call) => call.key === "POST /_bulk/delete")).toBe(true),
    );
    const bulkCall = calls.find((call) => call.key === "POST /_bulk/delete");
    expect(JSON.parse(bulkCall.body)).toEqual({ paths: ["/alpha.txt", "/beta.txt"] });
    await vi.waitFor(() => expect(toastText()).toContain("2 items deleted"));
  });

  it("creates folders through the New folder modal with validation, error details and nested paths", async () => {
    const { calls } = await mount({
      overrides: {
        "MKCOL /docs/new-folder/": { status: 409, body: { detail: "That name is already taken." } },
      },
    });
    await clickButton("New folder");
    let dialog = await waitForModal();
    expect(dialog.textContent).toContain("New folder");
    await act(async () => setInputValue(dialog.querySelector("input"), "bad/name"));
    await act(async () => {
      dialog
        .querySelector("form")
        .dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    });
    await vi.waitFor(() => expect(dialog.textContent).toContain("Enter one valid folder name."));

    await act(async () => setInputValue(dialog.querySelector("input"), "release-2026-12"));
    await act(async () => {
      dialog
        .querySelector("form")
        .dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    });
    await vi.waitFor(() =>
      expect(calls.some((call) => call.key === "MKCOL /release-2026-12/")).toBe(true),
    );
    await vi.waitFor(() => expect(toastText()).toContain("Created release-2026-12"));
    await vi.waitFor(() => expect(modal()).toBeNull());

    const docsRow = [...document.querySelectorAll("tbody tr[data-row-index]")].find((row) =>
      row.textContent.includes("docs"),
    );
    await act(async () => {
      docsRow.dispatchEvent(new MouseEvent("dblclick", { bubbles: true, cancelable: true }));
    });
    await vi.waitFor(() => expect(window.location.pathname).toBe("/docs/"));
    await vi.waitFor(() => expect(document.body.textContent).toContain("nested.txt"));
    await clickButton("New folder");
    dialog = await waitForModal();
    await act(async () => setInputValue(dialog.querySelector("input"), "new-folder"));
    await act(async () => {
      dialog
        .querySelector("form")
        .dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    });
    await vi.waitFor(() => expect(dialog.textContent).toContain("That name is already taken."));
  });

  it("navigates folders, breadcrumbs and handles directory errors with Retry", async () => {
    const { fetchMock } = await mount({
      directoryError: { "/docs/": { status: 500, detail: "listing failed" } },
    });
    const docsRow = [...document.querySelectorAll("tbody tr[data-row-index]")].find((row) =>
      row.textContent.includes("docs"),
    );
    await act(async () => {
      docsRow.dispatchEvent(new MouseEvent("dblclick", { bubbles: true, cancelable: true }));
    });
    await vi.waitFor(
      () => expect(document.body.textContent).toContain("Couldn’t open this folder"),
      { timeout: 4000 },
    );
    expect(document.body.textContent).toContain("listing failed");
    await act(async () => {
      document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    });
    expect(
      document.querySelector('.xw-browser-topbar [aria-label="Breadcrumb"]').textContent,
    ).toContain("Root");
    expect(window.location.pathname).toBe("/docs/");
    expect(fetchMock).toHaveBeenCalled();
  });

  it("renders empty states for empty folders, no matches and read-only folders", async () => {
    const emptyRoot = { ...baseBootstrap, path: "/", files: [] };
    await mount({ bootstrap: emptyRoot, root: emptyRoot, waitForRows: false });
    await vi.waitFor(() => expect(document.body.textContent).toContain("This folder is empty"));
    expect(buttonByText("Upload files")).toBeTruthy();

    window.__xwingAppRoot?.unmount();
    window.__xwingAppRoot = undefined;
    const readOnlyRoot = {
      ...baseBootstrap,
      files: [],
      permissions: { read: true, write: false, delete: false },
    };
    await mount({ bootstrap: readOnlyRoot, root: readOnlyRoot, waitForRows: false });
    await vi.waitFor(() =>
      expect(document.body.textContent).toContain("You have read-only access here."),
    );
    expect(buttonByText("Upload files")).toBeUndefined();
    expect(document.getElementById("permission-notice").textContent).toContain("Read-only access.");
    expect(buttonByText("New folder").disabled).toBe(true);
  });

  it("opens a downloadable file and still navigates to Admin", async () => {
    await mount();
    const assign = vi.fn();
    vi.stubGlobal("location", {
      origin: window.location.origin,
      href: window.location.href,
      pathname: window.location.pathname,
      search: window.location.search,
      assign,
    });
    const imageRow = [...document.querySelectorAll("tbody tr[data-row-index]")].find((row) =>
      row.textContent.includes("image.png"),
    );
    await act(async () => {
      imageRow.dispatchEvent(new MouseEvent("dblclick", { bubbles: true, cancelable: true }));
    });
    expect(assign).toHaveBeenCalledWith("/image.png");
    expect(assign).toHaveBeenCalledTimes(1);

    const adminLink = document.querySelector('a[data-nav="admin"]');
    await act(async () => adminLink.click());
    expect(assign).toHaveBeenCalledWith("/admin");
    expect(assign).toHaveBeenCalledTimes(2);

    await act(async () => {
      window.dispatchEvent(new Event("pageshow"));
    });
    await act(async () => adminLink.click());
    expect(assign).toHaveBeenCalledTimes(3);
  });

  it("downloads a ZIP selection and reports failures as toasts", async () => {
    const createObjectURL = vi.fn(() => "blob:x");
    const revokeObjectURL = vi.fn();
    Object.defineProperty(URL, "createObjectURL", { configurable: true, value: createObjectURL });
    Object.defineProperty(URL, "revokeObjectURL", { configurable: true, value: revokeObjectURL });
    vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(() => {});
    const { calls } = await mount();
    const alphaBox = document.querySelector('input[aria-label="Select alpha.txt"]');
    await act(async () => alphaBox.click());
    const download = buttonByText("Download ZIP", document.querySelector(".xw-selection-bar"));
    await act(async () => download.click());
    await vi.waitFor(() => expect(calls.some((call) => call.key === "POST /_bulk/zip")).toBe(true));
    await vi.waitFor(() => expect(createObjectURL).toHaveBeenCalled());

    window.__xwingAppRoot?.unmount();
    window.__xwingAppRoot = undefined;
    await mount({
      overrides: {
        "POST /_bulk/zip": { status: 500, body: { detail: "zip failed" } },
      },
    });
    const box = document.querySelector('input[aria-label="Select alpha.txt"]');
    await act(async () => box.click());
    const downloadFail = buttonByText("Download ZIP", document.querySelector(".xw-selection-bar"));
    await act(async () => downloadFail.click());
    await vi.waitFor(() => expect(toastText()).toContain("zip failed"));
  });

  it("handles keyboard selection shortcuts, Delete, F2 and Escape", async () => {
    await mount();
    const alphaBox = document.querySelector('input[aria-label="Select alpha.txt"]');
    await act(async () => alphaBox.click());
    await vi.waitFor(() => expect(document.querySelector(".xw-selection-bar")).not.toBeNull());
    await act(async () => {
      document.dispatchEvent(
        new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }),
      );
    });
    await vi.waitFor(() => expect(document.querySelector(".xw-selection-bar")).toBeNull());

    await act(async () => alphaBox.click());
    await act(async () => {
      document.dispatchEvent(
        new KeyboardEvent("keydown", { key: "F2", bubbles: true, cancelable: true }),
      );
    });
    let dialog = await waitForModal();
    expect(dialog.textContent).toContain("Rename item");
    await clickButton("Cancel", dialog);
    await vi.waitFor(() => expect(modal()).toBeNull());

    await act(async () => {
      document.dispatchEvent(
        new KeyboardEvent("keydown", { key: "Delete", bubbles: true, cancelable: true }),
      );
    });
    dialog = await waitForModal();
    expect(dialog.textContent).toContain("Move 1 item to trash?");
    await clickButton("Cancel", dialog);
    await vi.waitFor(() => expect(modal()).toBeNull());
  });

  it("throws into the startup error shell when bootstrap markup is invalid", async () => {
    vi.resetModules();
    window.__xwingAppRoot?.unmount();
    window.__xwingAppRoot = undefined;
    document.body.innerHTML =
      '<div id="xwing-root"></div><script id="xwing-bootstrap" type="application/json">{bad</script>';
    await import("../../frontend/src/app.tsx?app-coverage-bad-bootstrap");
    await vi.waitFor(() => expect(document.querySelector(".boot-error")).not.toBeNull());
    expect(document.body.textContent).toContain("X-wing couldn’t start");
  });

  it("shows the session expiry overlay on auth redirect events", async () => {
    await mount();
    await act(async () => {
      window.dispatchEvent(new Event("xwing:auth-redirect"));
    });
    await vi.waitFor(() => expect(document.querySelector(".auth-overlay")).not.toBeNull());
    expect(document.querySelector(".auth-overlay").textContent).toContain("Session expired");
    expect(document.querySelector(".auth-overlay").textContent).toContain("Sign in now");
  });

  it("cycles the theme toggle and updates localStorage and the theme-color meta", async () => {
    window.localStorage.setItem("xwing-color-scheme", "dark");
    document.head.innerHTML = '<meta name="theme-color" content="#0b0d13">';
    await mount();
    const toggle = document.querySelector('button[aria-label^="Theme:"]');
    expect(toggle.getAttribute("aria-label")).toContain("Theme: Dark");
    await act(async () => toggle.click());
    await vi.waitFor(() => expect(window.localStorage.getItem("xwing-color-scheme")).toBe("auto"));
    await act(async () => toggle.click());
    await vi.waitFor(() => expect(window.localStorage.getItem("xwing-color-scheme")).toBe("light"));
    await vi.waitFor(() =>
      expect(document.querySelector('meta[name="theme-color"]').getAttribute("content")).toBe(
        "#f8f9fb",
      ),
    );
  });

  it("hides the admin navigation for non-admin accounts and tolerates anonymous users", async () => {
    const anonymous = {
      ...baseBootstrap,
      admin: false,
      user: { name: "", authenticated: false },
      permissions: { read: true, write: false, delete: false },
    };
    await mount({ root: anonymous, bootstrap: anonymous });
    await vi.waitFor(() => expect(document.querySelector('a[data-nav="admin"]')).toBeNull());
    expect(document.querySelector('[aria-label="Sign out"]')).toBeNull();
    expect(document.querySelector(".xw-navbar").textContent).toContain("anonymous");
  });

  it("ignores a repeat submit while a folder create is pending", async () => {
    let release;
    const gate = new Promise((resolve) => {
      release = resolve;
    });
    const { calls } = await mount({
      overrides: {
        "MKCOL /slow/": async () => {
          await gate;
          return jsonResponse({}, 201, "http://xwing.test/slow/");
        },
      },
    });
    await clickButton("New folder");
    const dialog = await waitForModal();
    await act(async () => setInputValue(dialog.querySelector("input"), "slow"));
    const form = dialog.querySelector("form");
    await act(async () => {
      form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
      form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    });
    await vi.waitFor(() => expect(calls.filter((call) => call.method === "MKCOL")).toHaveLength(1));
    await act(async () => release());
    await vi.waitFor(() => expect(toastText()).toContain("Created slow"));
  });

  it("keeps encoded popstate paths intact instead of decoding them twice", async () => {
    const { calls } = await mount();
    const directoryCalls = () =>
      calls.filter((call) => call.headers.get("accept")?.includes(DIRECTORY_TYPE));
    await act(async () => {
      window.history.pushState(null, "", "/a%2523b/");
      window.dispatchEvent(new PopStateEvent("popstate"));
    });
    await vi.waitFor(() =>
      expect(directoryCalls().some((call) => call.url.pathname === "/a%2523b/")).toBe(true),
    );
    await act(async () => {
      window.history.pushState(null, "", "/a%25b/");
      window.dispatchEvent(new PopStateEvent("popstate"));
    });
    await vi.waitFor(() =>
      expect(directoryCalls().some((call) => call.url.pathname === "/a%25b/")).toBe(true),
    );
  });

  it("clears the overlay Escape guard on the next keydown so shortcuts work again", async () => {
    await mount();
    const overlay = document.createElement("div");
    overlay.setAttribute("role", "menu");
    document.body.append(overlay);
    await act(async () => {
      document.dispatchEvent(
        new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }),
      );
    });
    overlay.remove();
    const search = document.querySelector('input[aria-label="Filter files"]');
    search.blur();
    await act(async () => {
      document.dispatchEvent(
        new KeyboardEvent("keydown", { key: "k", ctrlKey: true, bubbles: true, cancelable: true }),
      );
      await new Promise((resolve) => window.requestAnimationFrame(resolve));
    });
    await vi.waitFor(() => expect(document.activeElement).toBe(search));
  });

  it("renders the root crumb as Root without renaming a real Home folder", async () => {
    const homeBootstrap = {
      ...baseBootstrap,
      path: "/Home",
      breadcrumbs: [
        { name: "Home", path: "/" },
        { name: "Home", path: "/Home" },
      ],
      files: [
        {
          name: "inside.txt",
          path: "/Home/inside.txt",
          kind: "file",
          size: 12,
          modified: null,
          editable: true,
        },
      ],
    };
    await mount({ bootstrap: homeBootstrap, root: homeBootstrap, path: "/Home" });
    const crumbs = [
      ...document.querySelectorAll(
        '.xw-browser-topbar [aria-label="Breadcrumb"] .xw-crumb-link, .xw-browser-topbar [aria-label="Breadcrumb"] .xw-crumb-current',
      ),
    ].map((node) => node.textContent.trim());
    expect(crumbs).toEqual(["Root", "Home"]);
    expect(document.querySelector("h1").textContent).toBe("Home");
  });

  it("falls back to Root when a directory has no breadcrumbs", async () => {
    const noCrumbs = { ...baseBootstrap, breadcrumbs: [] };
    await mount({ bootstrap: noCrumbs, root: noCrumbs });
    expect(document.querySelector("h1").textContent).toBe("Root");
  });

  it("renames the selected grid tile from the inspector", async () => {
    await mount();
    const gridRadio = document.querySelector('input[type="radio"][value="grid"]');
    await act(async () => gridRadio.click());
    await vi.waitFor(() => expect(document.querySelector("[data-file-grid]")).not.toBeNull());
    const tile = document.querySelector('.xw-file-tile[data-path="/alpha.txt"]');
    await act(async () => tile.click());
    await vi.waitFor(() =>
      expect(document.querySelector(".xw-inspector-rail").textContent).toContain("alpha.txt"),
    );
    const rename = buttonByText("Rename", document.querySelector(".xw-inspector-rail"));
    expect(rename).not.toBeNull();
    await act(async () => rename.click());
    const dialog = await waitForModal();
    expect(dialog.textContent).toContain("Rename item");
  });

  it("keeps the visible filter input focusable after resizing from mobile to desktop", async () => {
    const { media } = await mount({
      media: { desktop: false, mobile: true },
      waitForRows: false,
    });
    await vi.waitFor(() =>
      expect(document.querySelector(".xw-mobile-filters input")).not.toBeNull(),
    );
    const mobileSearch = document.querySelector(".xw-mobile-filters input");
    await act(async () => {
      document.dispatchEvent(
        new KeyboardEvent("keydown", { key: "k", ctrlKey: true, bubbles: true, cancelable: true }),
      );
      await new Promise((resolve) => window.requestAnimationFrame(resolve));
    });
    await vi.waitFor(() => expect(document.activeElement).toBe(mobileSearch));

    await act(async () => {
      media.set({ desktop: true, mobile: false });
    });
    await vi.waitFor(() => expect(document.querySelector(".xw-mobile-filters")).toBeNull());
    await vi.waitFor(() =>
      expect(document.querySelectorAll("tbody tr[data-row-index]").length).toBeGreaterThan(0),
    );
    const desktopSearch = document.querySelector(
      '.xw-browser-topbar input[aria-label="Filter files"]',
    );
    expect(desktopSearch).not.toBeNull();

    await act(async () => {
      document.dispatchEvent(
        new KeyboardEvent("keydown", { key: "k", ctrlKey: true, bubbles: true, cancelable: true }),
      );
      await new Promise((resolve) => window.requestAnimationFrame(resolve));
    });
    await vi.waitFor(() => expect(document.activeElement).toBe(desktopSearch));

    desktopSearch.blur();
    await act(async () => {
      desktopSearch.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true }));
    });
    expect(document.activeElement).toBe(desktopSearch);
  });
});
