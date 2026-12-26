import { act } from "../../frontend/node_modules/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const uploadMock = vi.hoisted(() => {
  const instances: any[] = [];
  class FakeUploadManager {
    snapshot: any = { items: [], active: 0, parallel: 2 };
    listeners = new Set<() => void>();
    calls: any = {
      add: [],
      retry: [],
      cancel: [],
      dismissCompleted: 0,
      dismissSuccessful: 0,
      setParallel: [],
    };
    constructor() {
      instances.push(this);
    }
    subscribe = (listener: () => void) => {
      this.listeners.add(listener);
      return () => {
        this.listeners.delete(listener);
      };
    };
    getSnapshot = () => this.snapshot;
    add = (files: any, destination: string, chunkSize: number) => {
      this.calls.add.push({ files: Array.from(files), destination, chunkSize });
    };
    retry = (id: string) => {
      this.calls.retry.push(id);
    };
    cancel = (id: string) => {
      this.calls.cancel.push(id);
    };
    dismissSuccessful = () => {
      this.calls.dismissSuccessful += 1;
      this.setItems(this.snapshot.items.filter((item: any) => item.status !== "completed"));
    };
    dismissCompleted = () => {
      this.calls.dismissCompleted += 1;
      this.setItems(
        this.snapshot.items.filter(
          (item: any) => item.status !== "completed" && item.status !== "cancelled",
        ),
      );
    };
    setParallel = (value: any) => {
      this.calls.setParallel.push(value);
      this.publish({ ...this.snapshot, parallel: value });
    };
    hasActive = () =>
      this.snapshot.items.some((item: any) =>
        ["queued", "preparing", "uploading", "retrying"].includes(item.status),
      );
    publish(next: any) {
      this.snapshot = {
        ...next,
        active: (next.items ?? []).filter((item: any) =>
          ["queued", "preparing", "uploading", "retrying"].includes(item.status),
        ).length,
      };
      for (const listener of [...this.listeners]) listener();
    }
    setItems(items: any[], extra: any = {}) {
      this.publish({ ...this.snapshot, items, ...extra });
    }
  }
  return { instances, FakeUploadManager };
});

vi.mock("../../frontend/src/upload-manager", () => ({
  UploadManager: uploadMock.FakeUploadManager,
}));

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
  {
    name: "beta.txt",
    path: "/beta.txt",
    kind: "file",
    size: null,
    modified: null,
    editable: true,
  },
  {
    name: "image.png",
    path: "/image.png",
    kind: "file",
    size: 2048,
    modified: "2026-08-01T12:00:00Z",
    editable: false,
  },
];

const baseBootstrap: any = {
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

const docsBootstrap: any = {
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

function jsonResponse(body: any, status = 200, url = "http://xwing.test/api", headers: any = {}) {
  return {
    ok: status >= 200 && status < 300,
    status,
    url,
    headers: new Headers({ "content-type": "application/json", ...headers }),
    json: async () => body,
    text: async () => (typeof body === "string" ? body : JSON.stringify(body)),
    blob: async () => new Blob([typeof body === "string" ? body : JSON.stringify(body)]),
  };
}

function directoryResponse(body: any) {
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

function installFetch(options: any) {
  const calls: any[] = [];
  const overrides: Record<string, any> = { ...(options.overrides ?? {}) };
  const fetchMock = vi.fn(async (input: any, init: any = {}) => {
    const url = new URL(String(input), "http://xwing.test");
    const method = init.method || "GET";
    const headers = new Headers(init.headers ?? {});
    const key = `${method} ${url.pathname}${url.search}`;
    const baseKey = `${method} ${url.pathname}`;
    calls.push({ key, method, url, init, headers, body: init.body });

    let override = overrides[key] ?? overrides[baseKey];
    if (typeof override === "function") override = await override({ url, init, headers, calls });
    if (override instanceof Error || typeof override === "string") throw override;
    if (override) {
      if (typeof override === "object" && "ok" in override) return override;
      return jsonResponse(override.body ?? override, override.status ?? 200, url.href);
    }

    const acceptsDirectory = headers.get("accept")?.includes(DIRECTORY_TYPE);
    if (method === "GET" && acceptsDirectory) {
      const path = decodeURIComponent(url.pathname);
      const error = options.directoryError?.[path];
      if (error) {
        return directoryResponse({
          status: error.status ?? 500,
          body: error.body ?? { detail: error.detail ?? "boom" },
        });
      }
      let data;
      if (typeof options.directory === "function") data = await options.directory(path, url);
      else if (path === "/docs/") data = options.docs ?? docsBootstrap;
      else data = options.root ?? baseBootstrap;
      if (data instanceof Error) throw data;
      if (data && typeof data === "object" && data.status && "body" in data) {
        return directoryResponse(data);
      }
      return directoryResponse(data ?? baseBootstrap);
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
      return {
        ok: true,
        status: 200,
        url: url.href,
        headers: new Headers({
          "content-type": "application/zip",
          "content-disposition": 'attachment; filename="files.zip"',
        }),
        blob: async () => new Blob(["PK\u0003\u0004zip"]),
      };
    }
    if (method === "GET" && /\.(txt|png)$/.test(url.pathname)) {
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
  return {
    fetchMock,
    calls,
    overrides,
    setOverride(key: string, value: any) {
      overrides[key] = value;
    },
    deleteOverride(key: string) {
      delete overrides[key];
    },
  };
}

function setInputValue(input: HTMLInputElement, value: string) {
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, value);
  input.dispatchEvent(new Event("input", { bubbles: true }));
  input.dispatchEvent(new Event("change", { bubbles: true }));
}

function buttons(root: ParentNode = document) {
  return [...root.querySelectorAll("button")];
}

function buttonByText(text: string, root: ParentNode = document) {
  return buttons(root).find((button) => button.textContent?.replace(/\s+/g, " ").trim() === text);
}

async function clickButton(text: string, root: ParentNode = document) {
  const button = buttonByText(text, root);
  if (!button) throw new Error(`No button named ${text}`);
  await act(async () => button.click());
}

function modal() {
  return document.querySelector<HTMLElement>(".mantine-Modal-content");
}

async function waitForModal() {
  await vi.waitFor(() => expect(modal()).not.toBeNull());
  return modal()!;
}

function toastText() {
  return [...document.querySelectorAll(".xw-toast")].map((node) => node.textContent).join(" | ");
}

function makeStorage() {
  const data = new Map();
  return {
    getItem: (key: any) => (data.has(String(key)) ? data.get(String(key)) : null),
    setItem: (key: any, value: any) => data.set(String(key), String(value)),
    removeItem: (key: any) => data.delete(String(key)),
    clear: () => data.clear(),
    key: (index: number) => [...data.keys()][index] ?? null,
    get length() {
      return data.size;
    },
  };
}

function createMatchMedia(initial: any = {}) {
  let state: any = {
    width: 1280,
    coarse: false,
    reduced: false,
    dark: true,
    ...initial,
  };
  const listeners = new Map<string, Set<(event: any) => void>>();
  const toPx = (value: string, unit: string) => Number(value) * (unit === "em" ? 16 : 1);
  const matchesFor = (query: string): boolean => {
    if (query.includes("prefers-reduced-motion")) return Boolean(state.reduced);
    if (query.includes("prefers-color-scheme: dark")) return Boolean(state.dark);
    if (query.includes("pointer: coarse")) return Boolean(state.coarse);
    const min = query.match(/min-width:\s*([\d.]+)(em|px)/);
    if (min && state.width < toPx(min[1]!, min[2]!)) return false;
    const max = query.match(/max-width:\s*([\d.]+)(em|px)/);
    if (max && state.width > toPx(max[1]!, max[2]!)) return false;
    return true;
  };
  const stub: any = vi.fn((query: string) => ({
    get matches() {
      return matchesFor(query);
    },
    media: query,
    addEventListener(type: string, handler: (event: any) => void) {
      if (type !== "change") return;
      const handlers = listeners.get(query) ?? new Set();
      handlers.add(handler);
      listeners.set(query, handlers);
    },
    removeEventListener(type: string, handler: (event: any) => void) {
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
  stub.set = (next: any) => {
    state = { ...state, ...next };
    for (const [query, handlers] of listeners) {
      for (const handler of [...handlers]) {
        handler({ matches: matchesFor(query), media: query });
      }
    }
  };
  return stub;
}

const initialBodyDataset = {
  authIdleTimeout: document.body.dataset.authIdleTimeout,
};

async function mount(options: any = {}) {
  vi.resetModules();
  uploadMock.instances.length = 0;
  window.history.replaceState(null, "", options.path ?? "/");
  window.__xwingAppRoot?.unmount();
  window.__xwingAppRoot = undefined;
  if (options.idle === undefined) delete document.body.dataset.authIdleTimeout;
  else document.body.dataset.authIdleTimeout = String(options.idle);
  const bootstrap = options.bootstrap ?? baseBootstrap;
  document.body.innerHTML = `
    <div id="xwing-root"></div>
    <div id="auth-overlay" hidden>
      <h2 id="auth-overlay-title"></h2>
      <p id="auth-overlay-message"></p>
      <button id="auth-overlay-action"></button>
    </div>
    <form id="logout-form" method="post" action="/_auth/logout" hidden></form>
    <script id="xwing-bootstrap" type="application/json">${JSON.stringify(bootstrap)}</script>
  `;
  const media = createMatchMedia(options.media ?? {});
  window.matchMedia = media;
  const harness = installFetch({ ...options, root: options.root ?? baseBootstrap });
  const { notifications } =
    await import("../../frontend/node_modules/@mantine/notifications/esm/index.mjs");
  notifications.clean();
  await act(async () => {
    await import("../../frontend/src/app.tsx");
  });
  await vi.waitFor(() => expect(document.querySelector(".xw-app")).not.toBeNull());
  if (options.waitForRows !== false) {
    const mobile = (options.media?.width ?? 1280) < 640;
    await vi.waitFor(() =>
      expect(
        document.querySelectorAll(mobile ? ".xw-mobile-row" : "tbody tr[data-row-index]").length,
      ).toBeGreaterThan(0),
    );
  }
  const upload = () => uploadMock.instances[uploadMock.instances.length - 1];
  return { ...harness, media, options, upload, notifications };
}

beforeEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  globalThis.IS_REACT_ACT_ENVIRONMENT = true;
  const storage = makeStorage();
  vi.stubGlobal("localStorage", storage);
  Object.defineProperty(window, "localStorage", { configurable: true, value: storage });
  const session = makeStorage();
  vi.stubGlobal("sessionStorage", session);
  Object.defineProperty(window, "sessionStorage", { configurable: true, value: session });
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
  globalThis.requestAnimationFrame = (callback: FrameRequestCallback) =>
    setTimeout(() => callback(Date.now()), 0) as unknown as number;
  globalThis.cancelAnimationFrame = (handle: number) => clearTimeout(handle);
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

afterEach(async () => {
  const { resetAuthRedirectForTests } = await import("../../frontend/src/shared.js");
  resetAuthRedirectForTests();
  const win =
    typeof window === "undefined"
      ? undefined
      : (window as Window & { __xwingAppRoot?: { unmount(): void } });
  win?.__xwingAppRoot?.unmount();
  if (win) win.__xwingAppRoot = undefined;
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  document.body.innerHTML = "";
  if (initialBodyDataset.authIdleTimeout === undefined) {
    delete document.body.dataset.authIdleTimeout;
  } else {
    document.body.dataset.authIdleTimeout = initialBodyDataset.authIdleTimeout;
  }
});

function keyDownDocument(init: KeyboardEventInit, target: EventTarget = document) {
  const event = new KeyboardEvent("keydown", {
    bubbles: true,
    cancelable: true,
    ...init,
  });
  target.dispatchEvent(event);
  return event;
}

function rowByText(text: string, selector = "tbody tr[data-row-index]") {
  return [...document.querySelectorAll<HTMLElement>(selector)].find((row) =>
    row.textContent?.includes(text),
  );
}

async function clickMenuItem(fileName: string, itemText: string) {
  const trigger = document.querySelector<HTMLButtonElement>(
    `button[aria-label="Actions for ${fileName}"]`,
  );
  if (!trigger) throw new Error(`No menu trigger for ${fileName}`);
  await act(async () => trigger.click());
  const item = await vi.waitFor(() => {
    const found = [...document.querySelectorAll<HTMLElement>('[role="menuitem"]')].find((node) =>
      node.textContent?.includes(itemText),
    );
    expect(found).toBeTruthy();
    return found!;
  });
  await act(async () => item.click());
  return item;
}

async function submitDialog(dialog: HTMLElement) {
  await act(async () => {
    dialog
      .querySelector("form")!
      .dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
  });
}

function deferred<T = unknown>() {
  let resolve!: (value: T) => void;
  let reject!: (error: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

describe("browser core coverage", () => {
  it("dismisses sort header mousedown defaults and drives row menu actions", async () => {
    const assign = vi.fn();
    await mount();
    vi.stubGlobal("location", {
      origin: window.location.origin,
      href: window.location.href,
      pathname: window.location.pathname,
      search: window.location.search,
      assign,
    });

    const nameHeader = document.querySelector<HTMLButtonElement>('button[aria-label^="Name"]')!;
    expect(
      nameHeader.dispatchEvent(
        new MouseEvent("mousedown", { bubbles: true, cancelable: true, detail: 1 }),
      ),
    ).toBe(true);
    expect(
      nameHeader.dispatchEvent(
        new MouseEvent("mousedown", { bubbles: true, cancelable: true, detail: 2 }),
      ),
    ).toBe(false);
    expect(
      nameHeader.dispatchEvent(
        new MouseEvent("mousedown", { bubbles: true, cancelable: true, shiftKey: true }),
      ),
    ).toBe(false);

    const imageTrigger = document.querySelector<HTMLButtonElement>(
      'button[aria-label="Actions for image.png"]',
    )!;
    await act(async () =>
      imageTrigger.dispatchEvent(new MouseEvent("dblclick", { bubbles: true })),
    );
    await act(async () => imageTrigger.click());
    await vi.waitFor(() => expect(document.querySelector('[role="menu"]')).not.toBeNull());
    const download = [...document.querySelectorAll<HTMLElement>('[role="menuitem"]')].find(
      (item) =>
        item.textContent?.includes("Download") && item.textContent?.trim() !== "Download file",
    );
    expect(download).toBeTruthy();
    await act(async () => {
      download!.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true }));
    });
    const details = [...document.querySelectorAll<HTMLElement>('[role="menuitem"]')].find((item) =>
      item.textContent?.includes("Details"),
    );
    await act(async () => details!.click());
    await vi.waitFor(() =>
      expect(document.querySelector(".xw-inspector-rail")?.textContent).toContain("image.png"),
    );

    const alphaTrigger = document.querySelector<HTMLButtonElement>(
      'button[aria-label="Actions for alpha.txt"]',
    )!;
    const triggerIcon = alphaTrigger.querySelector("svg")!;
    const iconDown = new MouseEvent("mousedown", { bubbles: true, cancelable: true, button: 0 });
    await act(async () => triggerIcon.dispatchEvent(iconDown));
    expect(iconDown.defaultPrevented).toBe(false);
    await act(async () => alphaTrigger.click());
    const openEditor = await vi.waitFor(() => {
      const item = [...document.querySelectorAll<HTMLElement>('[role="menuitem"]')].find((node) =>
        node.textContent?.includes("Open in Editor"),
      );
      expect(item).toBeTruthy();
      return item!;
    });
    await act(async () => openEditor.click());
    expect(assign).toHaveBeenCalledWith("/alpha.txt?edit");

    await act(async () => {
      const imageRow = rowByText("image.png")!;
      imageRow.dispatchEvent(new MouseEvent("dblclick", { bubbles: true, cancelable: true }));
    });
    expect(assign).toHaveBeenCalledTimes(1);
    await act(async () => {
      window.dispatchEvent(new Event("pageshow"));
    });
    await act(async () => {
      const imageRow = rowByText("image.png")!;
      imageRow.dispatchEvent(new MouseEvent("dblclick", { bubbles: true, cancelable: true }));
    });
    expect(assign).toHaveBeenCalledWith("/image.png");

    const docsTrigger = document.querySelector<HTMLButtonElement>(
      'button[aria-label="Actions for docs"]',
    )!;
    await act(async () => docsTrigger.click());
    const openFolder = await vi.waitFor(() => {
      const item = [...document.querySelectorAll<HTMLElement>('[role="menuitem"]')].find((node) =>
        node.textContent?.includes("Open folder"),
      );
      expect(item).toBeTruthy();
      return item!;
    });
    await act(async () => openFolder.click());
    await vi.waitFor(() => expect(document.body.textContent).toContain("nested.txt"));
  });

  it("deletes a single item and shows its undo action", async () => {
    const { upload } = await mount();
    expect(upload).toBeTruthy();
    const alphaBox = document.querySelector<HTMLInputElement>(
      'input[aria-label="Select alpha.txt"]',
    )!;
    await act(async () => alphaBox.click());
    await vi.waitFor(() =>
      expect(document.querySelector(".xw-selection-bar")?.textContent).toContain("1 selected"),
    );
    await clickButton("Delete", document.querySelector(".xw-selection-bar")!);
    const dialog = await waitForModal();
    expect(dialog.textContent).toContain("Move 1 item to trash?");
    await clickButton("Move to trash", dialog);
    await vi.waitFor(() => expect(toastText()).toContain("1 item deleted"));
    expect(buttons().some((button) => button.textContent?.trim() === "Undo")).toBe(true);
  });

  it("handles dialog validation, server failures, pending close guards and undo variants", async () => {
    const { calls, setOverride, notifications } = await mount();
    setOverride("MKCOL /taken/", { status: 409, body: { detail: "ignored" } });
    await clickButton("New folder");
    let dialog = await waitForModal();
    await act(async () => setInputValue(dialog.querySelector("input")!, "taken"));
    await submitDialog(dialog);
    await vi.waitFor(() => expect(dialog.textContent).toContain("That name is already taken."));
    expect(modal()).not.toBeNull();
    await clickButton("Cancel", dialog);
    await vi.waitFor(() => expect(modal()).toBeNull());

    let gate = deferred();
    setOverride("MKCOL /slow/", async () => {
      await gate.promise;
      return jsonResponse({}, 201, "http://xwing.test/slow/");
    });
    calls.length = 0;
    await clickButton("New folder");
    dialog = await waitForModal();
    await act(async () => setInputValue(dialog.querySelector("input")!, "slow"));
    const mkdirForm = dialog.querySelector("form")!;
    await act(async () => {
      mkdirForm.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
      mkdirForm.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    });
    await vi.waitFor(() => expect(calls.filter((call) => call.method === "MKCOL")).toHaveLength(1));
    await act(async () => {
      document.dispatchEvent(
        new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }),
      );
    });
    expect(modal()).not.toBeNull();
    await act(async () => gate.resolve(undefined));
    await vi.waitFor(() => expect(toastText()).toContain("Created slow"));
    await vi.waitFor(() => expect(modal()).toBeNull());

    await clickMenuItem("alpha.txt", "Rename");
    dialog = await waitForModal();
    expect(dialog.querySelector("input")!.value).toBe("alpha.txt");
    calls.length = 0;
    await submitDialog(dialog);
    await vi.waitFor(() => expect(modal()).toBeNull());
    expect(calls.some((call) => call.method === "MOVE")).toBe(false);

    await clickMenuItem("alpha.txt", "Rename");
    dialog = await waitForModal();
    await act(async () => setInputValue(dialog.querySelector("input")!, "bad/name"));
    await submitDialog(dialog);
    await vi.waitFor(() => expect(dialog.textContent).toContain("Enter one valid name."));
    setOverride("MOVE /alpha.txt", { status: 500, body: { detail: "rename boom" } });
    await act(async () => setInputValue(dialog.querySelector("input")!, "renamed.txt"));
    await submitDialog(dialog);
    await vi.waitFor(() => expect(dialog.textContent).toContain("rename boom"));
    await clickButton("Cancel", dialog);
    await vi.waitFor(() => expect(modal()).toBeNull());

    gate = deferred();
    setOverride("MOVE /alpha.txt", async () => {
      await gate.promise;
      return jsonResponse({}, 201, "http://xwing.test/renamed2.txt");
    });
    calls.length = 0;
    await clickMenuItem("alpha.txt", "Rename");
    dialog = await waitForModal();
    await act(async () => setInputValue(dialog.querySelector("input")!, "renamed2.txt"));
    const renameForm = dialog.querySelector("form")!;
    await act(async () => {
      renameForm.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
      renameForm.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    });
    await vi.waitFor(() => expect(calls.filter((call) => call.method === "MOVE")).toHaveLength(1));
    await act(async () => {
      document.dispatchEvent(
        new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }),
      );
    });
    expect(modal()).not.toBeNull();
    await act(async () => gate.resolve(undefined));
    await vi.waitFor(() => expect(toastText()).toContain("Renamed to renamed2.txt"));
    await vi.waitFor(() => expect(modal()).toBeNull());

    const alphaBox = document.querySelector<HTMLInputElement>(
      'input[aria-label="Select alpha.txt"]',
    )!;
    await act(async () => alphaBox.click());
    setOverride("DELETE /alpha.txt", { status: 500, body: { detail: "delete boom" } });
    await clickButton("Delete", document.querySelector(".xw-selection-bar")!);
    dialog = await waitForModal();
    await clickButton("Move to trash", dialog);
    await vi.waitFor(() => expect(dialog.textContent).toContain("delete boom"));
    await clickButton("Cancel", dialog);
    await vi.waitFor(() => expect(modal()).toBeNull());

    gate = deferred();
    setOverride("DELETE /alpha.txt", async () => {
      await gate.promise;
      return jsonResponse({ transaction_id: "tx-gated" }, 200, "http://xwing.test/alpha.txt");
    });
    calls.length = 0;
    await clickButton("Delete", document.querySelector(".xw-selection-bar")!);
    dialog = await waitForModal();
    const confirm = buttonByText("Move to trash", dialog)!;
    await act(async () => {
      confirm.click();
      confirm.click();
    });
    await vi.waitFor(() =>
      expect(calls.filter((call) => call.method === "DELETE")).toHaveLength(1),
    );
    await act(async () => {
      document.dispatchEvent(
        new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }),
      );
    });
    expect(modal()).not.toBeNull();
    await act(async () => gate.resolve(undefined));
    await vi.waitFor(() => expect(toastText()).toContain("1 item deleted"));
    await vi.waitFor(() => expect(modal()).toBeNull());

    setOverride("DELETE /alpha.txt", { body: {} });
    await act(async () => {
      document.querySelector<HTMLInputElement>('input[aria-label="Select alpha.txt"]')!.click();
    });
    await clickButton("Delete", document.querySelector(".xw-selection-bar")!);
    dialog = await waitForModal();
    await clickButton("Move to trash", dialog);
    await vi.waitFor(() => expect(modal()).toBeNull());
    expect(toastText()).toContain("1 item deleted");

    const deleteAndUndo = async (restore: unknown) => {
      await act(async () => notifications.clean());
      setOverride("DELETE /alpha.txt", { body: { transaction_id: "tx-undo" } });
      setOverride("POST /api/restore/tx-undo", restore);
      await act(async () => {
        document.querySelector<HTMLInputElement>('input[aria-label="Select alpha.txt"]')!.click();
      });
      await clickButton("Delete", document.querySelector(".xw-selection-bar")!);
      const confirmDialog = await waitForModal();
      await clickButton("Move to trash", confirmDialog);
      await vi.waitFor(() => expect(modal()).toBeNull());
      await vi.waitFor(() =>
        expect(buttons().some((button) => button.textContent?.trim() === "Undo")).toBe(true),
      );
      const undo = buttons()
        .filter((button) => button.textContent?.trim() === "Undo")
        .pop()!;
      await act(async () => undo.click());
      await vi.waitFor(() =>
        expect(toastText().includes("restored") || toastText().includes("restore exploded")).toBe(
          true,
        ),
      );
    };

    await deleteAndUndo({ body: { restored: 2 } });
    await vi.waitFor(() => expect(toastText()).toContain("2 items restored"));
    await deleteAndUndo({ body: {} });
    await vi.waitFor(() => expect(toastText()).toContain("Deleted items restored"));
    await deleteAndUndo({ status: 500, body: { detail: "restore exploded" } });
    await vi.waitFor(() => expect(toastText()).toContain("restore exploded"));

    await act(async () => notifications.clean());
    await act(async () => {
      document.querySelector<HTMLInputElement>('input[aria-label="Select alpha.txt"]')!.click();
      document.querySelector<HTMLInputElement>('input[aria-label="Select beta.txt"]')!.click();
    });
    await vi.waitFor(() =>
      expect(document.querySelector(".xw-selection-bar")?.textContent).toContain("2 selected"),
    );
    setOverride("POST /_bulk/delete", { body: { transaction_id: "tx-bulk-undo" } });
    await clickButton("Delete", document.querySelector(".xw-selection-bar")!);
    const bulkDialog = await waitForModal();
    expect(bulkDialog.textContent).toContain("Move 2 items to trash?");
    await clickButton("Move to trash", bulkDialog);
    await vi.waitFor(() => expect(toastText()).toContain("2 items deleted"));
    expect(calls.some((call) => call.key === "POST /_bulk/delete")).toBe(true);
  });

  it("covers checkbox, row, range selection and anchor bookkeeping", async () => {
    const opts = {
      media: {},
    };
    await mount(opts);
    const selectionBar = () => document.querySelector<HTMLElement>(".xw-selection-bar");
    const inlineText = (path: string) =>
      document.querySelector<HTMLElement>(`[data-path="${path}"]`)!;
    const clickRow = async (path: string, init: MouseEventInit = {}) => {
      await act(async () => {
        inlineText(path).dispatchEvent(
          new MouseEvent("click", { bubbles: true, cancelable: true, ...init }),
        );
      });
    };

    await clickRow("/beta.txt", { shiftKey: true });
    await vi.waitFor(() => expect(selectionBar()?.textContent).toContain("1 selected"));
    await act(async () => {
      document.querySelector<HTMLButtonElement>('button[aria-label="Clear selection"]')!.click();
    });
    await vi.waitFor(() => expect(selectionBar()).toBeNull());

    await clickRow("/alpha.txt", { shiftKey: true });
    await vi.waitFor(() => expect(selectionBar()?.textContent).toContain("2 selected"));
    await clickRow("/docs/", { shiftKey: true, metaKey: true });
    await vi.waitFor(() => expect(selectionBar()?.textContent).toContain("4 selected"));
    await clickRow("/image.png", { shiftKey: true, ctrlKey: true });
    await vi.waitFor(() => expect(selectionBar()?.textContent).toContain("4 selected"));

    await act(async () => {
      document.querySelector<HTMLButtonElement>('button[aria-label="Clear selection"]')!.click();
    });
    await vi.waitFor(() => expect(selectionBar()).toBeNull());

    await clickRow("/alpha.txt");
    await vi.waitFor(() => expect(selectionBar()?.textContent).toContain("1 selected"));
    await clickRow("/beta.txt");
    await vi.waitFor(() =>
      expect(document.querySelector(".xw-inspector-rail")?.textContent).toContain("beta.txt"),
    );
    await clickRow("/beta.txt");
    await vi.waitFor(() => expect(selectionBar()).toBeNull());

    await clickRow("/alpha.txt", { metaKey: true });
    await vi.waitFor(() => expect(selectionBar()?.textContent).toContain("1 selected"));
    await clickRow("/alpha.txt", { metaKey: true });
    await vi.waitFor(() => expect(selectionBar()).toBeNull());
    await clickRow("/beta.txt", { ctrlKey: true });
    await vi.waitFor(() => expect(selectionBar()?.textContent).toContain("1 selected"));

    await act(async () => {
      document.querySelector<HTMLButtonElement>('button[aria-label="Clear selection"]')!.click();
    });
    await vi.waitFor(() => expect(selectionBar()).toBeNull());

    const selectAll = document.querySelector<HTMLInputElement>('input[aria-label="Select all"]')!;
    await act(async () => selectAll.click());
    await vi.waitFor(() => expect(selectionBar()?.textContent).toContain("4 selected"));
    const docsBox = document.querySelector<HTMLInputElement>('input[aria-label="Select docs"]')!;
    await act(async () => docsBox.click());
    await vi.waitFor(() => expect(selectionBar()?.textContent).toContain("3 selected"));
    const alphaBox = document.querySelector<HTMLInputElement>(
      'input[aria-label="Select alpha.txt"]',
    )!;
    await act(async () => alphaBox.click());
    await vi.waitFor(() => expect(selectionBar()?.textContent).toContain("2 selected"));

    await clickRow("/image.png");
    await vi.waitFor(() => expect(selectionBar()?.textContent).toContain("1 selected"));
    const imageBox = document.querySelector<HTMLInputElement>(
      'input[aria-label="Select image.png"]',
    )!;
    await act(async () => imageBox.click());
    await vi.waitFor(() => expect(selectionBar()).toBeNull());

    await clickRow("/alpha.txt");
    await vi.waitFor(() => expect(selectionBar()?.textContent).toContain("1 selected"));
    const alphaRow = rowByText("alpha.txt")!;
    await act(async () => {
      alphaRow.dispatchEvent(
        new KeyboardEvent("keydown", {
          key: "ArrowDown",
          shiftKey: true,
          bubbles: true,
          cancelable: true,
        }),
      );
    });
    await vi.waitFor(() => expect(selectionBar()?.textContent).toContain("2 selected"));

    const focusRow = rowByText("beta.txt")!;
    await act(async () => focusRow.focus());
    await clickRow("/image.png", { detail: 2 });
    expect(selectionBar()).not.toBeNull();
  });

  it("cleans stale row selection and inspector state when the directory changes", async () => {
    let currentFiles: any[] = files.map((file) => ({ ...file }));
    const opts = {
      directory: () => ({
        ...baseBootstrap,
        files: currentFiles,
      }),
    };
    await mount(opts);
    currentFiles = files.map((file) => ({ ...file }));
    await act(async () => {
      document.dispatchEvent(new Event("visibilitychange"));
      await new Promise((resolve) => setTimeout(resolve, 60));
    });
    const selectionBar = () => document.querySelector<HTMLElement>(".xw-selection-bar");
    const alphaBox = document.querySelector<HTMLInputElement>(
      'input[aria-label="Select alpha.txt"]',
    )!;
    await act(async () => alphaBox.click());
    await vi.waitFor(() => expect(selectionBar()?.textContent).toContain("1 selected"));
    await clickMenuItem("alpha.txt", "Details");
    await vi.waitFor(() =>
      expect(document.querySelector(".xw-inspector-rail")?.textContent).toContain("alpha.txt"),
    );

    currentFiles = files.filter((file) => file.path !== "/alpha.txt");
    await act(async () => {
      document.dispatchEvent(new Event("visibilitychange"));
    });
    await vi.waitFor(() => expect(rowByText("alpha.txt")).toBeUndefined());
    await vi.waitFor(() => expect(selectionBar()).toBeNull());

    currentFiles = files.map((file) => ({ ...file }));
    await act(async () => {
      document.dispatchEvent(new Event("visibilitychange"));
    });
    await vi.waitFor(() =>
      expect(
        document.querySelector<HTMLInputElement>('input[aria-label="Select alpha.txt"]'),
      ).not.toBeNull(),
    );
    await act(async () => {
      document.querySelector<HTMLInputElement>('input[aria-label="Select alpha.txt"]')!.click();
    });
    await vi.waitFor(() => expect(selectionBar()?.textContent).toContain("1 selected"));
    await clickMenuItem("alpha.txt", "Details");
    currentFiles = [
      ...files.map((file) => ({ ...file })),
      {
        name: "extra.txt",
        path: "/extra.txt",
        kind: "file",
        size: 1,
        modified: null,
        editable: true,
      },
    ];
    await act(async () => {
      document.dispatchEvent(new Event("visibilitychange"));
    });
    await vi.waitFor(() => expect(rowByText("extra.txt")).toBeTruthy());
    await vi.waitFor(() =>
      expect(document.querySelector(".xw-inspector-rail")?.textContent).toContain("alpha.txt"),
    );
    expect(selectionBar()?.textContent).toContain("1 selected");
  });

  it("covers global and table keyboard shortcuts, slash suppression and popover guards", async () => {
    const assign = vi.fn();
    await mount();
    vi.stubGlobal("location", {
      origin: window.location.origin,
      href: window.location.href,
      pathname: window.location.pathname,
      search: window.location.search,
      assign,
    });
    const dblclick = () => new MouseEvent("dblclick", { bubbles: true, cancelable: true });
    const click = () => new MouseEvent("click", { bubbles: true, cancelable: true });
    const selectionBar = () => document.querySelector<HTMLElement>(".xw-selection-bar");
    const search = document.querySelector<HTMLInputElement>(
      '.xw-browser-topbar input[aria-label="Filter files"]',
    )!;
    const alphaText = () => document.querySelector<HTMLElement>('[data-path="/alpha.txt"]')!;
    const row = (name: string) => rowByText(name)!;

    let escape = keyDownDocument({ key: "Escape" });
    expect(escape.defaultPrevented).toBe(false);

    let shortcut = keyDownDocument({ key: "a", ctrlKey: true });
    expect(shortcut.defaultPrevented).toBe(true);
    await vi.waitFor(() => expect(selectionBar()?.textContent).toContain("4 selected"));
    shortcut = keyDownDocument({ key: "a", metaKey: true });
    expect(shortcut.defaultPrevented).toBe(true);
    escape = keyDownDocument({ key: "Escape" });
    expect(escape.defaultPrevented).toBe(true);
    await vi.waitFor(() => expect(selectionBar()).toBeNull());

    shortcut = keyDownDocument({ key: "a", ctrlKey: true, altKey: true });
    expect(shortcut.defaultPrevented).toBe(false);

    await act(async () => setInputValue(search, "zzzz"));
    await vi.waitFor(() => expect(document.body.textContent).toContain("No matches"));
    shortcut = keyDownDocument({ key: "a", ctrlKey: true });
    expect(shortcut.defaultPrevented).toBe(false);
    await clickButton("Clear filter");
    await vi.waitFor(() =>
      expect(document.querySelectorAll("tbody tr[data-row-index]")).toHaveLength(4),
    );

    await act(async () => alphaText().dispatchEvent(click()));
    await vi.waitFor(() => expect(selectionBar()?.textContent).toContain("1 selected"));
    await act(async () => alphaText().dispatchEvent(click()));
    await vi.waitFor(() => expect(selectionBar()).toBeNull());
    escape = keyDownDocument({ key: "Escape" });
    expect(escape.defaultPrevented).toBe(true);

    await clickMenuItem("alpha.txt", "Details");
    await vi.waitFor(() =>
      expect(document.querySelector(".xw-inspector-rail")?.textContent).toContain("alpha.txt"),
    );
    await vi.waitFor(() => expect(document.querySelector('[role="menu"]')).toBeNull());
    escape = keyDownDocument({ key: "Escape" });
    expect(escape.defaultPrevented).toBe(true);

    await act(async () => alphaText().dispatchEvent(click()));
    await vi.waitFor(() => expect(selectionBar()?.textContent).toContain("1 selected"));
    await act(async () => {
      keyDownDocument({ key: "F2" });
    });
    let dialog = await waitForModal();
    expect(dialog.textContent).toContain("Rename item");
    await clickButton("Cancel", dialog);
    await vi.waitFor(() => expect(modal()).toBeNull());

    await act(async () => alphaText().dispatchEvent(click()));
    await vi.waitFor(() => expect(selectionBar()).toBeNull());
    await act(async () => {
      keyDownDocument({ key: "F2" });
    });
    dialog = await waitForModal();
    expect(dialog.textContent).toContain("Rename item");
    await clickButton("Cancel", dialog);
    await vi.waitFor(() => expect(modal()).toBeNull());

    await act(async () => {
      keyDownDocument({ key: "Escape" });
    });
    shortcut = keyDownDocument({ key: "F2" });
    expect(shortcut.defaultPrevented).toBe(false);
    shortcut = keyDownDocument({ key: "Delete" });
    expect(shortcut.defaultPrevented).toBe(false);
    shortcut = keyDownDocument({ key: "Backspace" });
    expect(shortcut.defaultPrevented).toBe(false);
    const emptyWrapper = document.querySelector<HTMLElement>(".xw-admin-table")!;
    await act(async () => {
      emptyWrapper.dispatchEvent(
        new KeyboardEvent("keydown", { key: "Delete", bubbles: true, cancelable: true }),
      );
    });
    expect(modal()).toBeNull();

    await act(async () => alphaText().dispatchEvent(click()));
    await vi.waitFor(() => expect(selectionBar()?.textContent).toContain("1 selected"));
    await act(async () => alphaText().dispatchEvent(click()));
    await vi.waitFor(() => expect(selectionBar()).toBeNull());
    await act(async () => {
      keyDownDocument({ key: "Delete" });
    });
    dialog = await waitForModal();
    expect(dialog.textContent).toContain("Move 1 item to trash?");
    await clickButton("Cancel", dialog);
    await vi.waitFor(() => expect(modal()).toBeNull());

    const checkbox = document.querySelector<HTMLInputElement>(
      'input[aria-label="Select alpha.txt"]',
    )!;
    await act(async () => checkbox.click());
    await vi.waitFor(() => expect(selectionBar()?.textContent).toContain("1 selected"));
    await act(async () => {
      keyDownDocument({ key: "Delete" });
    });
    dialog = await waitForModal();
    expect(dialog.textContent).toContain("Move 1 item to trash?");
    await clickButton("Cancel", dialog);
    await vi.waitFor(() => expect(modal()).toBeNull());

    await act(async () => {
      keyDownDocument({ key: "Escape" });
    });
    await act(async () => {
      keyDownDocument({ key: "Delete" });
    });
    expect(modal()).toBeNull();

    await act(async () => {
      search.focus();
      keyDownDocument({ key: "Delete" }, search);
    });
    expect(modal()).toBeNull();
    const editable = document.createElement("div");
    Object.defineProperty(editable, "isContentEditable", { value: true });
    document.body.append(editable);
    shortcut = keyDownDocument({ key: "a", ctrlKey: true }, editable);
    expect(shortcut.defaultPrevented).toBe(false);
    editable.remove();

    search.blur();
    await act(async () => {
      checkbox.dispatchEvent(
        new KeyboardEvent("keydown", {
          key: "k",
          ctrlKey: true,
          bubbles: true,
          cancelable: true,
        }),
      );
      await new Promise((resolve) => window.requestAnimationFrame(resolve));
    });
    await vi.waitFor(() => expect(document.activeElement).toBe(search));
    search.blur();
    await act(async () => {
      keyDownDocument({ key: "k", metaKey: true });
      await new Promise((resolve) => window.requestAnimationFrame(resolve));
    });
    await vi.waitFor(() => expect(document.activeElement).toBe(search));
    search.blur();

    for (const modifier of [{ metaKey: true }, { ctrlKey: true }, { altKey: true }]) {
      shortcut = keyDownDocument({ key: "/", ...modifier });
      expect(shortcut.defaultPrevented).toBe(false);
    }

    await act(async () => {
      keyDownDocument({ key: "/" });
      const keypress = new KeyboardEvent("keypress", {
        key: "/",
        bubbles: true,
        cancelable: true,
      });
      document.dispatchEvent(keypress);
      expect(keypress.defaultPrevented).toBe(true);
    });
    const beforeWindow = new KeyboardEvent("keypress", {
      key: "/",
      bubbles: true,
      cancelable: true,
    });
    document.dispatchEvent(beforeWindow);
    expect(beforeWindow.defaultPrevented).toBe(false);

    await act(async () => {
      keyDownDocument({ key: "/" });
      const beforeinput = new InputEvent("beforeinput", {
        data: "x",
        bubbles: true,
        cancelable: true,
      });
      document.dispatchEvent(beforeinput);
      expect(beforeinput.defaultPrevented).toBe(false);
    });
    await act(async () => {
      keyDownDocument({ key: "/" });
      const beforeinput = new InputEvent("beforeinput", {
        data: "/",
        bubbles: true,
        cancelable: true,
      });
      document.dispatchEvent(beforeinput);
      expect(beforeinput.defaultPrevented).toBe(true);
    });

    search.blur();
    await act(async () => {
      setInputValue(search, "");
      keyDownDocument({ key: "/" });
      setInputValue(search, "/");
    });
    expect(search.value).toBe("");
    expect(window.location.search).not.toContain("q=");

    const menuTrigger = document.querySelector<HTMLButtonElement>(
      'button[aria-label="Actions for alpha.txt"]',
    )!;
    await act(async () => menuTrigger.click());
    await vi.waitFor(() => expect(document.querySelector('[role="menu"]')).not.toBeNull());
    search.blur();
    await act(async () => {
      keyDownDocument({ key: "k", ctrlKey: true });
      await new Promise((resolve) => window.requestAnimationFrame(resolve));
    });
    expect(document.activeElement).not.toBe(search);
    await act(async () => menuTrigger.click());
    await vi.waitFor(() => expect(document.querySelector('[role="menu"]')).toBeNull());

    const alphaRow = row("alpha.txt");
    let key = new KeyboardEvent("keydown", {
      key: "Delete",
      repeat: true,
      bubbles: true,
      cancelable: true,
    });
    alphaRow.dispatchEvent(key);
    expect(key.defaultPrevented).toBe(true);
    expect(modal()).toBeNull();
    key = new KeyboardEvent("keydown", {
      key: "F2",
      repeat: true,
      bubbles: true,
      cancelable: true,
    });
    alphaRow.dispatchEvent(key);
    expect(key.defaultPrevented).toBe(true);
    expect(modal()).toBeNull();
    key = new KeyboardEvent("keydown", {
      key: "x",
      repeat: true,
      bubbles: true,
      cancelable: true,
    });
    alphaRow.dispatchEvent(key);
    expect(key.defaultPrevented).toBe(false);

    await act(async () => alphaRow.focus());
    const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
    document.querySelector(".xw-admin-table")!.append(svg);
    const svgKey = new KeyboardEvent("keydown", {
      key: "F2",
      bubbles: true,
      cancelable: true,
    });
    svg.dispatchEvent(svgKey);
    dialog = await waitForModal();
    expect(dialog.textContent).toContain("Rename item");
    await clickButton("Cancel", dialog);
    await vi.waitFor(() => expect(modal()).toBeNull());
    svg.remove();

    await act(async () => alphaRow.focus());
    key = new KeyboardEvent("keydown", { key: "F2", bubbles: true, cancelable: true });
    alphaRow.dispatchEvent(key);
    expect(key.defaultPrevented).toBe(true);
    dialog = await waitForModal();
    await clickButton("Cancel", dialog);
    await vi.waitFor(() => expect(modal()).toBeNull());

    await act(async () => alphaRow.focus());
    key = new KeyboardEvent("keydown", { key: "Delete", bubbles: true, cancelable: true });
    alphaRow.dispatchEvent(key);
    expect(key.defaultPrevented).toBe(true);
    dialog = await waitForModal();
    expect(dialog.textContent).toContain("Move 1 item to trash?");
    await clickButton("Cancel", dialog);
    await vi.waitFor(() => expect(modal()).toBeNull());

    const tableWrapper = document.querySelector<HTMLElement>(".xw-admin-table")!;
    await act(async () => {
      keyDownDocument({ key: "Escape" });
      checkbox.click();
    });
    await vi.waitFor(() => expect(selectionBar()?.textContent).toContain("1 selected"));
    key = new KeyboardEvent("keydown", { key: "Delete", bubbles: true, cancelable: true });
    row("beta.txt").dispatchEvent(key);
    dialog = await waitForModal();
    expect(dialog.textContent).toContain("Move 1 item to trash?");
    await clickButton("Cancel", dialog);
    await vi.waitFor(() => expect(modal()).toBeNull());

    await act(async () => {
      keyDownDocument({ key: "Escape" });
    });
    const fakeRow = document.createElement("tr");
    fakeRow.dataset.rowIndex = "99";
    const fakeCell = document.createElement("td");
    const fakeText = document.createElement("span");
    fakeText.textContent = "ghost";
    fakeCell.append(fakeText);
    fakeRow.append(fakeCell);
    alphaRow.parentElement!.append(fakeRow);
    await act(async () => {
      const fakeKey = new KeyboardEvent("keydown", {
        key: "Delete",
        bubbles: true,
        cancelable: true,
      });
      fakeText.dispatchEvent(fakeKey);
    });
    expect(modal()).toBeNull();
    await act(async () => fakeText.dispatchEvent(dblclick()));
    fakeRow.remove();

    await act(async () => alphaText().dispatchEvent(click()));
    await vi.waitFor(() => expect(selectionBar()?.textContent).toContain("1 selected"));
    await act(async () => alphaText().dispatchEvent(click()));
    await vi.waitFor(() => expect(selectionBar()).toBeNull());
    const badRow = document.createElement("tr");
    badRow.dataset.rowIndex = "abc";
    const badCell = document.createElement("td");
    const badText = document.createElement("span");
    badText.textContent = "bad";
    badCell.append(badText);
    badRow.append(badCell);
    alphaRow.parentElement!.append(badRow);
    await act(async () => badText.dispatchEvent(dblclick()));
    await act(async () => {
      const badKey = new KeyboardEvent("keydown", {
        key: "Delete",
        bubbles: true,
        cancelable: true,
      });
      badText.dispatchEvent(badKey);
    });
    dialog = await waitForModal();
    expect(dialog.textContent).toContain("Move 1 item to trash?");
    await clickButton("Cancel", dialog);
    await vi.waitFor(() => expect(modal()).toBeNull());
    badRow.remove();

    const trigger = document.querySelector<HTMLButtonElement>(
      'button[aria-label="Actions for alpha.txt"]',
    )!;
    const before = assign.mock.calls.length;
    await act(async () => trigger.dispatchEvent(dblclick()));
    await act(async () => tableWrapper.dispatchEvent(dblclick()));
    const freshRow = alphaText().closest("tr")!;
    const selectionCell = freshRow.querySelector("[data-selection-cell]")!;
    await act(async () => selectionCell.dispatchEvent(dblclick()));
    const freshIcon = freshRow.querySelector(".xw-file-glyph svg")!;
    await act(async () => freshIcon.dispatchEvent(dblclick()));
    expect(assign.mock.calls.length).toBe(before);

    await act(async () => alphaText().dispatchEvent(dblclick()));
    expect(assign).toHaveBeenCalledWith("/alpha.txt?edit");
    await act(async () => {
      window.dispatchEvent(new Event("pageshow"));
    });
    await act(async () =>
      document.querySelector<HTMLElement>('[data-path="/image.png"]')!.dispatchEvent(dblclick()),
    );
    expect(assign).toHaveBeenCalledWith("/image.png");

    await act(async () =>
      document.querySelector<HTMLElement>('[data-path="/docs/"]')!.dispatchEvent(dblclick()),
    );
    await vi.waitFor(() => expect(document.body.textContent).toContain("nested.txt"));
  });

  it("signs out with an overlay and delayed logout form submission", async () => {
    await mount();
    vi.useFakeTimers();
    const submit = vi.spyOn(HTMLFormElement.prototype, "submit").mockImplementation(() => {});
    const signOut = document.querySelector<HTMLButtonElement>('button[aria-label="Sign out"]')!;
    await act(async () => signOut.click());
    expect(document.querySelector(".auth-overlay")?.textContent).toContain("Signing out");
    expect(submit).not.toHaveBeenCalled();
    await act(async () => {
      vi.advanceTimersByTime(1400);
    });
    expect(submit).not.toHaveBeenCalled();
    await act(async () => {
      vi.advanceTimersByTime(200);
    });
    expect(submit).toHaveBeenCalledTimes(1);
  });

  it("consumes the transfers deep link and opens the transfers drawer", async () => {
    await mount({ path: "/?transfers=1&keep=yes#frag" });
    await vi.waitFor(() =>
      expect(document.querySelector(".xw-panel-drawer")?.textContent).toContain("Transfers"),
    );
    expect(window.location.search).toBe("?keep=yes");
    expect(window.location.hash).toBe("#frag");

    await mount({ path: "/?transfers=1" });
    await vi.waitFor(() =>
      expect(document.querySelector(".xw-panel-drawer")?.textContent).toContain("Transfers"),
    );
    expect(window.location.search).toBe("");
  });

  it("tracks refresh failures, refuses background refresh while busy and guards unload", async () => {
    const { calls, setOverride, deleteOverride, upload } = await mount();
    const directoryFetches = () =>
      calls.filter(
        (call) =>
          call.method === "GET" &&
          call.headers.get("accept")?.includes(DIRECTORY_TYPE) &&
          call.headers.get("accept") !== null,
      );
    const descriptor = Object.getOwnPropertyDescriptor(document, "visibilityState");
    let visibility = "hidden";
    Object.defineProperty(document, "visibilityState", {
      configurable: true,
      get: () => visibility,
    });
    const beforeHidden = directoryFetches().length;
    await act(async () => {
      document.dispatchEvent(new Event("visibilitychange"));
      await new Promise((resolve) => setTimeout(resolve, 30));
    });
    expect(directoryFetches().length).toBe(beforeHidden);

    visibility = "visible";
    const mgr = upload();
    const activeItem = {
      id: "busy",
      name: "busy.txt",
      relativePath: "busy.txt",
      destination: "/",
      size: 10,
      uploaded: 1,
      speed: 0,
      status: "uploading",
    };
    await act(async () => mgr.setItems([activeItem]));
    const beforeBusy = directoryFetches().length;
    await act(async () => {
      document.dispatchEvent(new Event("visibilitychange"));
      await new Promise((resolve) => setTimeout(resolve, 30));
    });
    expect(directoryFetches().length).toBe(beforeBusy);

    const unload = new Event("beforeunload", { cancelable: true });
    window.dispatchEvent(unload);
    expect(unload.defaultPrevented).toBe(true);
    await act(async () => mgr.setItems([]));
    const idleUnload = new Event("beforeunload", { cancelable: true });
    window.dispatchEvent(idleUnload);
    expect(idleUnload.defaultPrevented).toBe(false);

    if (descriptor) Object.defineProperty(document, "visibilityState", descriptor);
    else Reflect.deleteProperty(document, "visibilityState");

    const baseline = directoryFetches().length;
    setOverride("GET /", { status: 500, body: { detail: "refresh broken" } });
    await act(async () => {
      document.dispatchEvent(new Event("visibilitychange"));
    });
    await vi.waitFor(() => expect(directoryFetches().length).toBe(baseline + 1), {
      timeout: 2000,
    });
    await vi.waitFor(
      () => expect(document.body.textContent).toContain("Couldn’t open this folder"),
      { timeout: 4000 },
    );
    expect(directoryFetches().length).toBe(baseline + 2);

    await clickButton("Retry");
    await vi.waitFor(() => expect(directoryFetches().length).toBe(baseline + 4), {
      timeout: 4000,
    });
    await act(async () => {
      document.dispatchEvent(new Event("visibilitychange"));
    });
    await vi.waitFor(() => expect(directoryFetches().length).toBe(baseline + 6), {
      timeout: 4000,
    });
    await vi.waitFor(() =>
      expect(document.body.textContent).toContain("Couldn't refresh — retrying"),
    );

    deleteOverride("GET /");
    await act(async () => {
      document.dispatchEvent(new Event("visibilitychange"));
    });
    await vi.waitFor(() =>
      expect(document.body.textContent).not.toContain("Couldn't refresh — retrying"),
    );
    await vi.waitFor(() =>
      expect(document.querySelectorAll("tbody tr[data-row-index]").length).toBeGreaterThan(0),
    );
  });

  it("auto-refreshes after uploads and wires desktop upload bars and the transfers drawer", async () => {
    const { calls, upload } = await mount();
    const mgr = upload();
    const directoryFetches = () =>
      calls.filter((call) => call.headers.get("accept")?.includes(DIRECTORY_TYPE));
    const before = directoryFetches().length;
    const baseItem = {
      name: "done.txt",
      relativePath: "done.txt",
      size: 5,
      uploaded: 5,
      speed: 0,
    };
    await act(async () =>
      mgr.setItems([
        {
          ...baseItem,
          id: "other",
          name: "other.txt",
          relativePath: "other.txt",
          destination: "/docs",
          status: "completed",
        },
      ]),
    );
    await new Promise((resolve) => setTimeout(resolve, 200));
    expect(directoryFetches().length).toBe(before);

    await act(async () =>
      mgr.setItems([
        {
          ...baseItem,
          id: "done1",
          destination: "/",
          status: "completed",
        },
      ]),
    );
    await vi.waitFor(() => expect(directoryFetches().length).toBeGreaterThan(before), {
      timeout: 1000,
    });
    const afterRefresh = directoryFetches().length;
    await act(async () =>
      mgr.setItems([
        {
          ...baseItem,
          id: "done1",
          destination: "/",
          status: "completed",
        },
      ]),
    );
    await new Promise((resolve) => setTimeout(resolve, 220));
    expect(directoryFetches().length).toBe(afterRefresh);

    const failed = {
      id: "f1",
      name: "fail.txt",
      relativePath: "fail.txt",
      destination: "/",
      size: 100,
      uploaded: 0,
      speed: 0,
      status: "failed",
      error: "Network down",
    };
    const working = {
      id: "w1",
      name: "work.txt",
      relativePath: "work.txt",
      destination: "/",
      size: 100,
      uploaded: 10,
      speed: 1,
      status: "uploading",
    };
    await act(async () => mgr.setItems([failed]));
    expect(document.querySelector(".xw-upload-bar")?.textContent).toContain("Network down");
    await act(async () =>
      document.querySelector<HTMLButtonElement>('button[aria-label="Retry fail.txt"]')!.click(),
    );
    expect(mgr.calls.retry).toContain("f1");
    await act(async () => mgr.setItems([working]));
    await act(async () =>
      document.querySelector<HTMLButtonElement>('button[aria-label="Cancel work.txt"]')!.click(),
    );
    expect(mgr.calls.cancel).toContain("w1");

    await act(async () =>
      document.querySelector<HTMLAnchorElement>('a[data-nav="transfers"]')!.click(),
    );
    await vi.waitFor(() =>
      expect(document.querySelector(".xw-panel-drawer")?.textContent).toContain("Transfers"),
    );
    const drawer = () => document.querySelector<HTMLElement>(".xw-panel-drawer")!;
    await act(async () =>
      mgr.setItems([
        {
          ...baseItem,
          id: "complete",
          name: "complete.txt",
          relativePath: "complete.txt",
          destination: "/",
          status: "completed",
        },
        {
          ...baseItem,
          id: "cancelled",
          name: "cancelled.txt",
          relativePath: "cancelled.txt",
          destination: "/",
          uploaded: 0,
          status: "cancelled",
        },
        failed,
        working,
      ]),
    );
    await act(async () => buttonByText("Clear finished", drawer())!.click());
    expect(mgr.calls.dismissCompleted).toBe(1);
    await act(async () =>
      drawer().querySelector<HTMLButtonElement>('button[aria-label="Retry fail.txt"]')!.click(),
    );
    expect(mgr.calls.retry.filter((id: string) => id === "f1").length).toBeGreaterThanOrEqual(2);
    await act(async () =>
      drawer().querySelector<HTMLButtonElement>('button[aria-label="Cancel work.txt"]')!.click(),
    );
    expect(mgr.calls.cancel.filter((id: string) => id === "w1").length).toBeGreaterThanOrEqual(2);

    const clickedInputs: HTMLInputElement[] = [];
    const clickSpy = vi.spyOn(HTMLInputElement.prototype, "click").mockImplementation(function (
      this: HTMLInputElement,
    ) {
      clickedInputs.push(this);
    });
    await act(async () => buttonByText("Upload", drawer())!.click());
    expect(
      clickedInputs.some(
        (input) => input.type === "file" && !input.hasAttribute("webkitdirectory"),
      ),
    ).toBe(true);
    await act(async () =>
      drawer()
        .querySelector<HTMLButtonElement>('button[aria-label="More upload options"]')!
        .click(),
    );
    const uploadFolder = await vi.waitFor(() => {
      const item = [...document.querySelectorAll<HTMLElement>('[role="menuitem"]')].find((node) =>
        node.textContent?.includes("Upload folder"),
      );
      expect(item).toBeTruthy();
      return item!;
    });
    await act(async () => uploadFolder.click());
    expect(
      clickedInputs.some((input) => input.type === "file" && input.hasAttribute("webkitdirectory")),
    ).toBe(true);
    clickSpy.mockRestore();

    const parallelEight = drawer().querySelector<HTMLInputElement>(
      'input[type="radio"][value="8"]',
    );
    expect(parallelEight).toBeTruthy();
    await act(async () => parallelEight!.click());
    expect(mgr.calls.setParallel).toContain(8);

    await act(async () =>
      drawer().querySelector<HTMLButtonElement>('button[aria-label="Close transfers"]')!.click(),
    );
    await vi.waitFor(() => expect(document.querySelector(".xw-panel-drawer")).toBeNull());
  });

  it("auto-dismisses completed uploads after the timeout and cleans up timers", async () => {
    const { upload } = await mount();
    const mgr = upload();
    vi.useFakeTimers();
    const completed = {
      id: "c1",
      name: "c1.txt",
      relativePath: "c1.txt",
      destination: "/",
      size: 5,
      uploaded: 5,
      speed: 0,
      status: "completed",
    };
    const activeBase = {
      name: "a.txt",
      relativePath: "a.txt",
      destination: "/",
      size: 5,
      uploaded: 1,
      speed: 1,
    };
    for (const status of ["queued", "preparing", "uploading", "retrying"]) {
      await act(async () =>
        mgr.setItems([completed, { ...activeBase, id: `a-${status}`, status }]),
      );
    }
    await act(async () =>
      mgr.setItems([{ ...activeBase, id: "active-only", status: "uploading" }]),
    );
    await act(async () =>
      mgr.setItems([
        {
          ...activeBase,
          id: "failed-only",
          status: "failed",
        },
      ]),
    );
    await act(async () => mgr.setItems([completed]));
    expect(mgr.calls.dismissSuccessful).toBe(0);
    await act(async () => {
      vi.advanceTimersByTime(3999);
    });
    expect(mgr.calls.dismissSuccessful).toBe(0);
    await act(async () => {
      vi.advanceTimersByTime(1);
      await Promise.resolve();
    });
    expect(mgr.calls.dismissSuccessful).toBe(1);

    await act(async () => mgr.setItems([{ ...completed, id: "c2" }]));
    await act(async () => mgr.setItems([{ ...activeBase, id: "active-2", status: "retrying" }]));
    await act(async () => {
      vi.advanceTimersByTime(5000);
    });
    expect(mgr.calls.dismissSuccessful).toBe(1);
  });

  it("accepts dropped files, reports unusable drops and runs drag feedback timers", async () => {
    const { upload, notifications } = await mount();
    const mgr = upload();
    const dropRoot = document.querySelector<HTMLElement>(".xw-browser-root")!
      .firstElementChild as HTMLElement;
    const fireDrop = async (dataTransfer: unknown) => {
      const event = new Event("drop", { bubbles: true, cancelable: true });
      if (dataTransfer !== undefined) {
        Object.defineProperty(event, "dataTransfer", { value: dataTransfer });
      }
      await act(async () => {
        dropRoot.dispatchEvent(event);
      });
    };

    const droppedFile = new File(["hello"], "hello.txt");
    await fireDrop({ types: ["Files"], files: [droppedFile], items: [] });
    await vi.waitFor(() => expect(mgr.calls.add.length).toBeGreaterThan(0));
    expect(mgr.calls.add[0].destination).toBe("/");
    expect(mgr.calls.add[0].files).toHaveLength(1);
    expect(mgr.calls.add[0].files[0].relativePath).toBe("hello.txt");

    await act(async () => notifications.clean());
    await fireDrop({ types: ["Files"], files: [], items: [] });
    await vi.waitFor(() => expect(toastText()).toContain("That drop contained no files"));

    await act(async () => notifications.clean());
    const badEntry = {
      isFile: true,
      name: "bad.txt",
      file: (_ok: unknown, fail: () => void) => fail(),
    };
    await fireDrop({
      types: ["Files"],
      files: [],
      items: [{ kind: "file", webkitGetAsEntry: () => badEntry }],
    });
    await vi.waitFor(() => expect(toastText()).toContain("Nothing could be read"));

    const throwingTransfer = {
      types: ["Files"],
      get items(): never {
        throw new Error("drop traversal failed");
      },
      files: [],
    };
    await fireDrop(throwingTransfer);
    await vi.waitFor(() => expect(mgr.calls.add.length).toBe(1));

    let failSlowEntry: (() => void) | undefined;
    const slowEntry = {
      isFile: true,
      name: "slow.txt",
      file: (_ok: unknown, fail: () => void) => {
        failSlowEntry = fail;
      },
    };
    const beforeSlowRace = mgr.calls.add.length;
    await act(async () => {
      const slowDrop = new Event("drop", { bubbles: true, cancelable: true });
      Object.defineProperty(slowDrop, "dataTransfer", {
        value: {
          types: ["Files"],
          files: [],
          items: [{ kind: "file", webkitGetAsEntry: () => slowEntry }],
        },
      });
      dropRoot.dispatchEvent(slowDrop);
      await Promise.resolve();
    });
    expect(failSlowEntry).toBeTypeOf("function");
    await act(async () => {
      const fastFile = new File(["fast"], "fast-after-slow.txt");
      failSlowEntry!();
      const fastDrop = new Event("drop", { bubbles: true, cancelable: true });
      Object.defineProperty(fastDrop, "dataTransfer", {
        value: { types: ["Files"], files: [fastFile], items: [] },
      });
      dropRoot.dispatchEvent(fastDrop);
    });
    await vi.waitFor(() => expect(mgr.calls.add.length).toBe(beforeSlowRace + 1));
    expect(mgr.calls.add[mgr.calls.add.length - 1].files[0]).toBeInstanceOf(File);

    Object.defineProperty(dropRoot, "files", { configurable: true, value: [droppedFile] });
    await fireDrop(undefined);
    Reflect.deleteProperty(dropRoot, "files");

    vi.useFakeTimers();
    const browserRoot = document.querySelector<HTMLElement>(".xw-browser-root")!;
    const drag = (type: string) => {
      const event = new Event(type, { bubbles: true, cancelable: true });
      browserRoot.dispatchEvent(event);
      return event;
    };

    let entered = drag("dragenter");
    expect(entered.defaultPrevented).toBe(true);
    await vi.waitFor(() =>
      expect(document.querySelector(".xw-drop-target")?.textContent).toContain(
        "Drop files anywhere to upload",
      ),
    );
    drag("dragenter");
    drag("dragleave");
    expect(document.querySelector(".xw-drop-target")).not.toBeNull();
    drag("dragleave");
    await vi.waitFor(() => expect(document.querySelector(".xw-drop-target")).toBeNull());

    drag("dragover");
    await vi.waitFor(() => expect(document.querySelector(".xw-drop-target")).not.toBeNull());
    await act(async () => {
      vi.advanceTimersByTime(1500);
    });
    await vi.waitFor(() =>
      expect(document.querySelector(".xw-drop-wait")?.textContent).toContain("Preparing upload…"),
    );
    await act(async () => {
      vi.advanceTimersByTime(15000);
    });
    await vi.waitFor(() =>
      expect(document.querySelector(".xw-drop-wait")?.textContent).toContain(
        "Upload hasn't started yet.",
      ),
    );
    const clicks: HTMLInputElement[] = [];
    const clickSpy = vi.spyOn(HTMLInputElement.prototype, "click").mockImplementation(function (
      this: HTMLInputElement,
    ) {
      clicks.push(this);
    });
    await act(async () => buttonByText("Choose files")!.click());
    expect(clicks.some((input) => input.type === "file")).toBe(true);
    clickSpy.mockRestore();
    await act(async () =>
      document
        .querySelector<HTMLButtonElement>('button[aria-label="Dismiss upload status"]')!
        .click(),
    );
    await vi.waitFor(() => expect(document.querySelector(".xw-drop-wait")).toBeNull());

    drag("dragenter");
    await vi.waitFor(() => expect(document.querySelector(".xw-drop-target")).not.toBeNull());
    await act(async () => {
      window.dispatchEvent(new Event("blur"));
    });
    await vi.waitFor(() => expect(document.querySelector(".xw-drop-target")).toBeNull());

    drag("dragenter");
    await act(async () => {
      window.dispatchEvent(new Event("dragend"));
    });
    await vi.waitFor(() => expect(document.querySelector(".xw-drop-target")).toBeNull());

    drag("dragenter");
    await act(async () => {
      dropRoot.dispatchEvent(new Event("drop", { bubbles: true, cancelable: true }));
    });
    await vi.waitFor(() => expect(document.querySelector(".xw-drop-target")).toBeNull());

    const hiddenDescriptor = Object.getOwnPropertyDescriptor(document, "hidden");
    let hidden = false;
    Object.defineProperty(document, "hidden", { configurable: true, get: () => hidden });
    drag("dragenter");
    await act(async () => {
      hidden = false;
      document.dispatchEvent(new Event("visibilitychange"));
    });
    expect(document.querySelector(".xw-drop-target")).not.toBeNull();
    await act(async () => {
      hidden = true;
      document.dispatchEvent(new Event("visibilitychange"));
    });
    await vi.waitFor(() => expect(document.querySelector(".xw-drop-target")).toBeNull());
    if (hiddenDescriptor) Object.defineProperty(document, "hidden", hiddenDescriptor);
    else Reflect.deleteProperty(document, "hidden");
    drag("dragleave");
    expect(entered.defaultPrevented).toBe(true);
  });

  it("queues explicit file and folder input picks and header upload controls", async () => {
    const { upload } = await mount();
    const mgr = upload();
    const hiddenInputs = [
      ...document.querySelectorAll<HTMLInputElement>('input[type="file"][hidden]'),
    ];
    const fileInput = hiddenInputs.find((input) => !input.hasAttribute("webkitdirectory"))!;
    const folderInput = hiddenInputs.find((input) => input.hasAttribute("webkitdirectory"))!;
    expect(fileInput).toBeTruthy();
    expect(folderInput).toBeTruthy();

    const file = new File(["x"], "picked.txt");
    const changeWith = async (input: HTMLInputElement, files: unknown) => {
      Object.defineProperty(input, "files", { configurable: true, value: files });
      await act(async () => {
        input.dispatchEvent(new Event("change", { bubbles: true }));
      });
    };

    await changeWith(fileInput, null);
    expect(mgr.calls.add).toHaveLength(0);
    await changeWith(fileInput, []);
    await vi.waitFor(() => expect(toastText()).toContain("That selection contained no files"));
    await changeWith(fileInput, [file]);
    expect(mgr.calls.add).toHaveLength(1);
    expect(mgr.calls.add[0].destination).toBe("/");
    expect(mgr.calls.add[0].files[0].name).toBe("picked.txt");

    const folderFile = new File(["y"], "folder.txt");
    await changeWith(folderInput, null);
    await changeWith(folderInput, [folderFile]);
    expect(mgr.calls.add).toHaveLength(2);
    expect(mgr.calls.add[1].files[0].name).toBe("folder.txt");
    await changeWith(folderInput, []);
    await vi.waitFor(() => expect(toastText()).toMatch(/That selection contained no files/));

    const clickedInputs: HTMLInputElement[] = [];
    const clickSpy = vi.spyOn(HTMLInputElement.prototype, "click").mockImplementation(function (
      this: HTMLInputElement,
    ) {
      clickedInputs.push(this);
    });
    const topbar = document.querySelector<HTMLElement>(".xw-browser-topbar")!;
    await act(async () => buttonByText("Upload", topbar)!.click());
    expect(clickedInputs.some((input) => input === fileInput)).toBe(true);
    await act(async () =>
      topbar.querySelector<HTMLButtonElement>('button[aria-label="More upload options"]')!.click(),
    );
    const uploadFolder = await vi.waitFor(() => {
      const item = [...document.querySelectorAll<HTMLElement>('[role="menuitem"]')].find((node) =>
        node.textContent?.includes("Upload folder"),
      );
      expect(item).toBeTruthy();
      return item!;
    });
    await act(async () => uploadFolder.click());
    expect(clickedInputs.some((input) => input === folderInput)).toBe(true);
    clickSpy.mockRestore();
  });

  it("renders tight desktop tables, tablet selection details and reduced motion", async () => {
    await mount({ media: { width: 1100 } });
    const tightHeaders = [...document.querySelectorAll("thead th")].map((th) =>
      th.textContent?.trim(),
    );
    expect(tightHeaders.join(" ")).toContain("Name");
    expect(tightHeaders.join(" ")).toContain("Size");
    expect(tightHeaders.join(" ")).not.toContain("Modified");

    await mount({ media: { width: 800 } });
    const alphaBox = document.querySelector<HTMLInputElement>(
      'input[aria-label="Select alpha.txt"]',
    )!;
    await act(async () => alphaBox.click());
    const bar = document.querySelector<HTMLElement>(".xw-selection-bar")!;
    expect(bar.textContent).toContain("1 selected · alpha.txt");
    const details = buttonByText("Details", bar);
    expect(details).toBeTruthy();
    await act(async () => details!.click());
    await vi.waitFor(() =>
      expect(document.querySelector(".xw-inspector-drawer")?.textContent).toContain("alpha.txt"),
    );
    await vi.waitFor(() => expect(document.querySelector(".xw-selection-bar")).toBeNull());
    const closeDrawer = document.querySelector<HTMLButtonElement>(
      '.xw-inspector-drawer button[aria-label="Close details"]',
    )!;
    await act(async () => closeDrawer.click());
    await vi.waitFor(() =>
      expect(document.querySelector(".xw-selection-bar")?.textContent).toContain("1 selected"),
    );
    const betaBox = document.querySelector<HTMLInputElement>(
      'input[aria-label="Select beta.txt"]',
    )!;
    await act(async () => betaBox.click());
    await vi.waitFor(() =>
      expect(document.querySelector(".xw-selection-bar")?.textContent).toContain("2 selected"),
    );
    expect(buttonByText("Details", document.querySelector(".xw-selection-bar")!)).toBeUndefined();

    const platformDescriptor = Object.getOwnPropertyDescriptor(navigator, "platform");
    Object.defineProperty(navigator, "platform", { configurable: true, value: "MacIntel" });
    const { upload } = await mount({ media: { width: 800, reduced: true } });
    const macBox = document.querySelector<HTMLInputElement>(
      'input[aria-label="Select alpha.txt"]',
    )!;
    await act(async () => macBox.click());
    await vi.waitFor(() =>
      expect(document.querySelector(".xw-selection-bar")?.textContent).toContain("1 selected"),
    );
    await act(async () =>
      upload().setItems([
        {
          id: "reduced-done",
          name: "done.txt",
          relativePath: "done.txt",
          destination: "/",
          size: 1,
          uploaded: 1,
          speed: 0,
          status: "completed",
        },
      ]),
    );
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 10));
    });
    if (platformDescriptor) {
      Object.defineProperty(navigator, "platform", platformDescriptor);
    } else {
      Reflect.deleteProperty(navigator, "platform");
    }
  });

  it("renders empty, read-only and write-without-delete permission states", async () => {
    const emptyRoot = { ...baseBootstrap, files: [] };
    await mount({ bootstrap: emptyRoot, root: emptyRoot, waitForRows: false });
    await vi.waitFor(() => expect(document.body.textContent).toContain("This folder is empty"));
    const clicked: HTMLInputElement[] = [];
    const clickSpy = vi.spyOn(HTMLInputElement.prototype, "click").mockImplementation(function (
      this: HTMLInputElement,
    ) {
      clicked.push(this);
    });
    const uploadButton = buttonByText("Upload files")!;
    await act(async () => uploadButton.click());
    expect(clicked.some((input) => input.type === "file")).toBe(true);
    await act(async () =>
      uploadButton.dispatchEvent(new MouseEvent("dblclick", { bubbles: true, cancelable: true })),
    );
    expect(clicked).toHaveLength(1);
    clickSpy.mockRestore();

    const readOnly = {
      ...baseBootstrap,
      permissions: { read: true, write: false, delete: false },
    };
    await mount({ bootstrap: readOnly, root: readOnly });
    expect(document.getElementById("permission-notice")?.textContent).toContain(
      "Read-only access.",
    );
    expect(buttonByText("New folder")!.disabled).toBe(true);
    const alphaBox = document.querySelector<HTMLInputElement>(
      'input[aria-label="Select alpha.txt"]',
    )!;
    await act(async () => alphaBox.click());
    const bar = document.querySelector<HTMLElement>(".xw-selection-bar")!;
    const deleteButton = buttonByText("Delete", bar)!;
    expect(deleteButton.disabled).toBe(true);
    expect(deleteButton.getAttribute("aria-describedby")).toBe("permission-notice");
    const root = document.querySelector<HTMLElement>(".xw-browser-root")!;
    const dragEnter = new Event("dragenter", { bubbles: true, cancelable: true });
    const dragOver = new Event("dragover", { bubbles: true, cancelable: true });
    await act(async () => {
      root.dispatchEvent(dragEnter);
      root.dispatchEvent(dragOver);
    });
    expect(dragEnter.defaultPrevented).toBe(false);
    expect(document.querySelector(".xw-drop-target")).toBeNull();
    expect(dragOver).toBeTruthy();
    const hiddenInputs = [
      ...document.querySelectorAll<HTMLInputElement>('input[type="file"][hidden]'),
    ];
    const fileInput = hiddenInputs.find((input) => !input.hasAttribute("webkitdirectory"))!;
    Object.defineProperty(fileInput, "files", {
      configurable: true,
      value: [new File(["x"], "blocked.txt")],
    });
    await act(async () => fileInput.dispatchEvent(new Event("change", { bubbles: true })));
    await act(async () => {
      document.dispatchEvent(new MouseEvent("mousedown", { bubbles: true }));
    });
    const alphaText = document.querySelector<HTMLElement>('[data-path="/alpha.txt"]')!;
    await act(async () => alphaText.dispatchEvent(new MouseEvent("click", { bubbles: true })));
    await act(async () => alphaText.dispatchEvent(new MouseEvent("click", { bubbles: true })));
    await act(async () => {
      keyDownDocument({ key: "F2" });
      keyDownDocument({ key: "Delete" });
    });
    expect(modal()).toBeNull();
    const readOnlyRow = rowByText("alpha.txt")!;
    await act(async () => {
      readOnlyRow.dispatchEvent(
        new KeyboardEvent("keydown", { key: "F2", bubbles: true, cancelable: true }),
      );
      readOnlyRow.dispatchEvent(
        new KeyboardEvent("keydown", { key: "Delete", bubbles: true, cancelable: true }),
      );
    });
    expect(modal()).toBeNull();

    const writeOnlyEmpty = {
      ...baseBootstrap,
      files: [],
      permissions: { read: true, write: false, delete: true },
    };
    await mount({
      bootstrap: writeOnlyEmpty,
      root: writeOnlyEmpty,
      waitForRows: false,
    });
    await vi.waitFor(() =>
      expect(document.body.textContent).toContain("You don't have permission to add files here."),
    );
    expect(document.getElementById("permission-notice")?.textContent).toContain(
      "Uploads, folder creation and renaming are disabled",
    );
  });

  it("supports mobile rows, selection actions, upload bars, drawer details and crumbs", async () => {
    const assign = vi.fn();
    const { upload } = await mount({ media: { width: 500 } });
    const mgr = upload();
    const mobileRow = (path: string) =>
      document.querySelector<HTMLElement>(`.xw-mobile-row[data-path="${path}"]`)!;
    const mainFor = (path: string) =>
      mobileRow(path).querySelector<HTMLButtonElement>(".xw-mobile-row-main")!;
    const selectionBar = () => document.querySelector<HTMLElement>(".xw-selection-bar");

    const label = mobileRow("/alpha.txt").querySelector<HTMLElement>(".xw-mobile-select")!;
    await act(async () => {
      label.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true }));
      label.dispatchEvent(new MouseEvent("dblclick", { bubbles: true, cancelable: true }));
    });
    await act(async () => {
      label.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true }));
    });
    if (selectionBar()) {
      await act(async () => {
        document.querySelector<HTMLButtonElement>('button[aria-label="Clear selection"]')!.click();
      });
      await vi.waitFor(() => expect(selectionBar()).toBeNull());
    }

    const docsMain = mainFor("/docs/");
    await act(async () => {
      docsMain.dispatchEvent(new MouseEvent("dblclick", { bubbles: true, cancelable: true }));
    });
    await vi.waitFor(() => expect(document.body.textContent).toContain("nested.txt"));
    const crumb = document.querySelector<HTMLElement>(".xw-mobile-filters .xw-crumb-link")!;
    await act(async () => {
      crumb.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true }));
    });
    await vi.waitFor(() => expect(document.body.textContent).toContain("alpha.txt"));

    const alphaCheckbox =
      mobileRow("/alpha.txt").querySelector<HTMLInputElement>('input[type="checkbox"]')!;
    await act(async () => alphaCheckbox.click());
    await vi.waitFor(() => expect(selectionBar()?.textContent).toContain("1 selected"));
    const mobileDetails = document.querySelector<HTMLButtonElement>(
      'button[aria-label="Details"]',
    )!;
    expect(mobileDetails).toBeTruthy();
    expect(buttonByText("ZIP", selectionBar())).toBeTruthy();
    await act(async () => mobileDetails.click());
    await vi.waitFor(() =>
      expect(document.querySelector(".xw-inspector-drawer")?.textContent).toContain("alpha.txt"),
    );
    await vi.waitFor(() => expect(selectionBar()).toBeNull());
    const closeDetails = document.querySelector<HTMLButtonElement>(
      '.xw-inspector-drawer button[aria-label="Close details"]',
    )!;
    await act(async () => closeDetails.click());
    await vi.waitFor(() => expect(document.querySelector(".xw-inspector-drawer")).toBeNull());
    await vi.waitFor(() => expect(selectionBar()?.textContent).toContain("1 selected"));

    await act(async () =>
      mgr.setItems([
        {
          id: "mob-working",
          name: "mob.txt",
          relativePath: "mob.txt",
          destination: "/",
          size: 100,
          uploaded: 10,
          speed: 1,
          status: "uploading",
        },
      ]),
    );
    await vi.waitFor(() =>
      expect(document.querySelector(".xw-mobile-upload-bar")?.textContent).toContain("Uploading"),
    );
    const scroll = document.querySelector<HTMLElement>(".xw-mobile-scroll")!;
    expect(scroll.className).toContain("xw-mobile-scroll--selection");
    expect(scroll.className).toContain("xw-mobile-scroll--uploading");
    expect(scroll.className).toContain("xw-mobile-scroll--both-bars");
    expect(selectionBar()?.className).toContain("xw-selection-bar--lifted");
    await act(async () =>
      document.querySelector<HTMLButtonElement>('button[aria-label="Cancel upload"]')!.click(),
    );
    expect(mgr.calls.cancel).toContain("mob-working");

    await act(async () =>
      mgr.setItems([
        {
          id: "mob-failed",
          name: "fail.txt",
          relativePath: "fail.txt",
          destination: "/",
          size: 100,
          uploaded: 0,
          speed: 0,
          status: "failed",
          error: "Network down",
        },
      ]),
    );
    await act(async () =>
      document.querySelector<HTMLButtonElement>('button[aria-label="Retry chunk"]')!.click(),
    );
    expect(mgr.calls.retry).toContain("mob-failed");
    await act(async () => mgr.setItems([]));
    await vi.waitFor(() => expect(selectionBar()?.textContent).toContain("1 selected"));
    expect(scroll.className).not.toContain("xw-mobile-scroll--uploading");

    await act(async () => {
      document.querySelector<HTMLButtonElement>('button[aria-label="Clear selection"]')!.click();
    });
    await vi.waitFor(() => expect(selectionBar()).toBeNull());

    const betaMain = mainFor("/beta.txt");
    await act(async () => {
      const shiftDown = new MouseEvent("mousedown", {
        bubbles: true,
        cancelable: true,
        shiftKey: true,
      });
      betaMain.dispatchEvent(shiftDown);
      expect(shiftDown.defaultPrevented).toBe(true);
      const doubleDown = new MouseEvent("mousedown", {
        bubbles: true,
        cancelable: true,
        detail: 2,
      });
      betaMain.dispatchEvent(doubleDown);
      expect(doubleDown.defaultPrevented).toBe(true);
      const normalDown = new MouseEvent("mousedown", {
        bubbles: true,
        cancelable: true,
        detail: 1,
      });
      betaMain.dispatchEvent(normalDown);
      expect(normalDown.defaultPrevented).toBe(false);
    });
    await act(async () => betaMain.click());
    await vi.waitFor(() => expect(selectionBar()?.textContent).toContain("1 selected"));
    await act(async () => {
      betaMain.dispatchEvent(
        new KeyboardEvent("keydown", { key: " ", bubbles: true, cancelable: true }),
      );
    });
    await vi.waitFor(() => expect(selectionBar()).toBeNull());
    vi.stubGlobal("location", {
      origin: window.location.origin,
      href: window.location.href,
      pathname: window.location.pathname,
      search: window.location.search,
      assign,
    });
    await act(async () => {
      betaMain.dispatchEvent(
        new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }),
      );
    });
    expect(assign).toHaveBeenCalledWith("/beta.txt?edit");
    await act(async () => window.dispatchEvent(new Event("pageshow")));
    await act(async () => {
      betaMain.dispatchEvent(
        new KeyboardEvent("keydown", { key: "x", bubbles: true, cancelable: true }),
      );
    });
    await act(async () => {
      betaMain.dispatchEvent(new MouseEvent("dblclick", { bubbles: true, cancelable: true }));
    });
    expect(assign).toHaveBeenCalledWith("/beta.txt?edit");
  });

  it("retries a failed mobile folder listing", async () => {
    const opts = {
      media: { width: 500 },
      directoryError: { "/docs/": { status: 500, detail: "listing failed" } },
    };
    await mount(opts);
    const docsMain = document.querySelector<HTMLButtonElement>(
      '.xw-mobile-row[data-path="/docs/"] .xw-mobile-row-main',
    )!;
    await act(async () => {
      docsMain.dispatchEvent(new MouseEvent("dblclick", { bubbles: true, cancelable: true }));
    });
    await vi.waitFor(
      () => expect(document.body.textContent).toContain("Couldn’t open this folder"),
      { timeout: 4000 },
    );
    expect(document.body.textContent).toContain("listing failed");
    delete opts.directoryError["/docs/"];
    await act(async () => buttonByText("Retry")!.click());
    await vi.waitFor(() => expect(document.body.textContent).toContain("nested.txt"));
  });

  it("handles spa navigation guards, files and admin links, crumbs and inspector close", async () => {
    const assign = vi.fn();
    const { calls } = await mount();
    vi.stubGlobal("location", {
      origin: window.location.origin,
      href: window.location.href,
      pathname: window.location.pathname,
      search: window.location.search,
      assign,
    });
    const adminLink = document.querySelector<HTMLAnchorElement>('a[data-nav="admin"]')!;
    for (const init of [
      { metaKey: true },
      { ctrlKey: true },
      { shiftKey: true },
      { altKey: true },
      { button: 1 },
    ]) {
      const event = new MouseEvent("click", { bubbles: true, cancelable: true, ...init });
      await act(async () => adminLink.dispatchEvent(event));
      expect(event.defaultPrevented).toBe(false);
      expect(assign).not.toHaveBeenCalled();
    }
    let click = new MouseEvent("click", { bubbles: true, cancelable: true });
    await act(async () => adminLink.dispatchEvent(click));
    expect(click.defaultPrevented).toBe(true);
    expect(assign).toHaveBeenCalledWith("/admin");
    click = new MouseEvent("click", { bubbles: true, cancelable: true });
    await act(async () => adminLink.dispatchEvent(click));
    expect(assign).toHaveBeenCalledTimes(1);
    await act(async () => window.dispatchEvent(new Event("pageshow")));
    await act(async () => adminLink.dispatchEvent(new MouseEvent("click", { bubbles: true })));
    expect(assign).toHaveBeenCalledTimes(2);

    const docsText = document.querySelector<HTMLElement>('[data-path="/docs/"]')!;
    await act(async () =>
      docsText.dispatchEvent(new MouseEvent("dblclick", { bubbles: true, cancelable: true })),
    );
    await vi.waitFor(() => expect(document.body.textContent).toContain("nested.txt"));
    const crumb = document.querySelector<HTMLElement>(".xw-browser-topbar .xw-crumb-link")!;
    await act(async () =>
      crumb.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true })),
    );
    await vi.waitFor(() => expect(document.body.textContent).toContain("alpha.txt"));

    const docsTextToOpen = document.querySelector<HTMLElement>('[data-path="/docs/"]')!;
    await act(async () =>
      docsTextToOpen.dispatchEvent(new MouseEvent("dblclick", { bubbles: true, cancelable: true })),
    );
    await vi.waitFor(() => expect(document.body.textContent).toContain("nested.txt"));
    const filesLink = document.querySelector<HTMLAnchorElement>('a[data-nav="files"]')!;
    await act(async () =>
      filesLink.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true })),
    );
    await vi.waitFor(() => expect(document.body.textContent).toContain("alpha.txt"));
    const beforeSame = calls.filter((call) =>
      call.headers.get("accept")?.includes(DIRECTORY_TYPE),
    ).length;
    await act(async () =>
      filesLink.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true })),
    );
    await vi.waitFor(() =>
      expect(
        calls.filter((call) => call.headers.get("accept")?.includes(DIRECTORY_TYPE)).length,
      ).toBe(beforeSame),
    );

    await act(async () => {
      document
        .querySelector<HTMLElement>('[data-path="/docs/"]')!
        .dispatchEvent(new MouseEvent("dblclick", { bubbles: true, cancelable: true }));
    });
    await vi.waitFor(() => expect(document.body.textContent).toContain("nested.txt"));
    await clickMenuItem("nested.txt", "Details");
    await vi.waitFor(() =>
      expect(document.querySelector(".xw-inspector-rail")?.textContent).toContain("nested.txt"),
    );
    await vi.waitFor(() => expect(document.querySelector('[role="menu"]')).toBeNull());
    const closeInspector = document.querySelector<HTMLButtonElement>(
      '.xw-inspector-rail button[aria-label="Close details"]',
    )!;
    await act(async () => closeInspector.click());
    await vi.waitFor(() =>
      expect(document.querySelector(".xw-inspector-rail")?.textContent).not.toContain("nested.txt"),
    );
  });

  it("opens and closes the navigation drawer", async () => {
    await mount();
    const toggle = document.querySelector<HTMLButtonElement>(
      'button[aria-label="Toggle navigation"]',
    )!;
    await act(async () => toggle.click());
    await vi.waitFor(() => expect(document.querySelector(".xw-nav-drawer")).not.toBeNull());
    await act(async () =>
      document
        .querySelector<HTMLButtonElement>('.xw-nav-drawer button[aria-label="Close navigation"]')!
        .click(),
    );
    await vi.waitFor(() => expect(document.querySelector(".xw-nav-drawer")).toBeNull());
    await act(async () => toggle.click());
    await vi.waitFor(() => expect(document.querySelector(".xw-nav-drawer")).not.toBeNull());
    await act(async () => {
      keyDownDocument({ key: "Escape" });
    });
    await vi.waitFor(() => expect(document.querySelector(".xw-nav-drawer")).toBeNull());
  });

  it("downloads ZIP selections with fallback names and reports download failures", async () => {
    const createObjectURL = vi.fn(() => "blob:zip");
    const revokeObjectURL = vi.fn();
    Object.defineProperty(URL, "createObjectURL", { configurable: true, value: createObjectURL });
    Object.defineProperty(URL, "revokeObjectURL", { configurable: true, value: revokeObjectURL });
    const anchors: Array<{ download: string; href: string }> = [];
    vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(function (
      this: HTMLAnchorElement,
    ) {
      anchors.push({ download: this.download, href: this.href });
    });
    const { setOverride, notifications, upload, fetchMock } = await mount();
    const mgr = upload();
    const selectionBar = () => document.querySelector<HTMLElement>(".xw-selection-bar");
    const select = async (label: string) => {
      await act(async () => {
        document.querySelector<HTMLInputElement>(`input[aria-label="Select ${label}"]`)!.click();
      });
    };
    await select("alpha.txt");
    await select("beta.txt");
    await vi.waitFor(() => expect(selectionBar()?.textContent).toContain("2 selected"));

    let gate = deferred<unknown>();
    setOverride("POST /_bulk/zip", async () => await gate.promise);
    await act(async () => buttonByText("Download ZIP", selectionBar())!.click());
    await vi.waitFor(() => expect(document.body.textContent).toContain("Zipping 2 files…"));
    await act(async () =>
      gate.resolve({
        ok: true,
        status: 200,
        url: "http://xwing.test/_bulk/zip",
        headers: new Headers({ "content-type": "application/zip" }),
        blob: async () => new Blob(["zip"]),
      }),
    );
    await vi.waitFor(() => expect(anchors).toHaveLength(1));
    expect(anchors[0]!.download).toBe("xwing-selection.zip");
    expect(createObjectURL).toHaveBeenCalled();

    const betaBox = document.querySelector<HTMLInputElement>(
      'input[aria-label="Select beta.txt"]',
    )!;
    await act(async () => betaBox.click());
    await vi.waitFor(() => expect(selectionBar()?.textContent).toContain("1 selected"));
    gate = deferred<unknown>();
    setOverride("POST /_bulk/zip", async () => await gate.promise);
    await act(async () => buttonByText("Download ZIP", selectionBar())!.click());
    await vi.waitFor(() => expect(document.body.textContent).toContain("Zipping 1 file…"));
    await act(async () =>
      gate.resolve({
        ok: true,
        status: 200,
        url: "http://xwing.test/_bulk/zip",
        headers: new Headers({
          "content-type": "application/zip",
          "content-disposition": 'attachment; filename="one.zip"',
        }),
        blob: async () => new Blob(["zip"]),
      }),
    );
    await vi.waitFor(() => expect(anchors).toHaveLength(2));
    expect(anchors[1]!.download).toBe("one.zip");

    await act(async () => notifications.clean());
    setOverride("POST /_bulk/zip", () => ({
      ok: true,
      status: 200,
      url: "http://xwing.test/_bulk/zip",
      headers: new Headers({ "content-type": "application/zip" }),
      blob: async () => {
        throw new Error("blob failed");
      },
    }));
    await act(async () => buttonByText("Download ZIP", selectionBar())!.click());
    await vi.waitFor(() => expect(toastText()).toContain("blob failed"));

    await act(async () => notifications.clean());
    setOverride("POST /_bulk/zip", () => {
      throw "raw failure";
    });
    await act(async () => buttonByText("Download ZIP", selectionBar())!.click());
    await vi.waitFor(() => expect(toastText()).toContain("Something went wrong"));

    await act(async () => notifications.clean());
    setOverride("POST /_bulk/zip", () => {
      throw new Error("authentication required");
    });
    const beforeAuth = fetchMock.mock.calls.length;
    await act(async () => buttonByText("Download ZIP", selectionBar())!.click());
    await vi.waitFor(() => expect(fetchMock.mock.calls.length).toBeGreaterThan(beforeAuth));
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 20));
    });
    expect(toastText()).not.toContain("authentication required");

    await act(async () => mgr.setItems([]));
  });
});
