import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

// Captured before any test installs fake timers: jsdom's rAF visual clock
// can stall after the fake-timer tests in this file, which leaves Mantine's
// Modal transition (a double-rAF) never mounting its content. Driving rAF
// from this real timer keeps modal rendering deterministic in every order.
// Fake timers below therefore exclude rAF/cAF: sinon's uninstall would
// otherwise delete these globals and break deferred passive unmount effects.
const realSetTimeout = globalThis.setTimeout;
const realClearTimeout = globalThis.clearTimeout;

// Real timers scheduled during a test outlive it: unmount does not clear
// them, and fake-timer uninstall only reaps fake ones. The 1500ms auth
// redirect timer (shared.js beginAuthRedirect) therefore fires into
// whichever test happens to be running 1.5s later and calls that test's
// stubbed location.assign as a phantom second navigation. Track real
// timers created during each test and clear the pending ones at teardown
// so no timer crosses a test boundary.
const pendingRealTimers = new Set();

function trackedSetTimeout(callback, delay, ...args) {
  if (typeof callback !== "function") return realSetTimeout(callback, delay, ...args);
  let handle;
  handle = realSetTimeout(() => {
    pendingRealTimers.delete(handle);
    callback(...args);
  }, delay);
  pendingRealTimers.add(handle);
  return handle;
}

function installAnimationFrameStub() {
  globalThis.requestAnimationFrame = (callback) => realSetTimeout(() => callback(Date.now()), 0);
  globalThis.cancelAnimationFrame = (handle) => clearTimeout(handle);
}

const baseBoot = {
  path: "/README.md",
  directory: "/",
  filename: "README.md",
  displayPath: "/README.md",
  extension: "md",
  content: "Browser regression fixture\n",
  truncated: false,
  totalSize: 27,
  previewBytes: 27,
  user: { name: "alice", authenticated: true },
  canWrite: true,
  maxChunkBytes: 8 * 1024 * 1024,
  cspNonce: "",
  authIdleTimeout: 0,
};

let view;
let updateListener;
let searchOpen;
let closeCount;

const compartmentLog = { ofCalls: [], reconfigureCalls: [] };

function installCodeMirror({ languageThrows = false, languageMissing = false, compartmentMode = null } = {}) {
  view = null;
  updateListener = null;
  searchOpen = false;
  closeCount = 0;
  compartmentLog.ofCalls.length = 0;
  compartmentLog.reconfigureCalls.length = 0;
  const make = () => ({});
  const cm = {
    EditorView: class {
      static editable = { of: make };
      static lineWrapping = {};
      static updateListener = {
        of: listener => {
          updateListener = listener;
          return {};
        },
      };
      static cspNonce = { of: make };
      static contentAttributes = { of: make };
      constructor(options) {
        this.state = options.state;
        view = this;
      }
      focus() {
        this.focused = true;
      }
      destroy() {
        this.destroyed = true;
      }
    },
    EditorState: {
      create: options => ({ doc: { toString: () => options.doc }, options }),
      readOnly: { of: make },
    },
    basicSetup: {},
    keymap: { of: make },
    indentWithTab: {},
    oneDark: {},
    langs: languageMissing ? {} : new Proxy({}, {
      get: (_target, key) => () => {
        if (languageThrows) throw new Error(`no ${String(key)} language`);
        return { language: key };
      },
    }),
    searchPanelOpen: () => searchOpen,
    closeSearchPanel: () => {
      closeCount += 1;
      searchOpen = false;
    },
  };
  if (compartmentMode === "works" || compartmentMode === "throws") {
    cm.Compartment = class {
      constructor() {
        if (compartmentMode === "throws") throw new Error("no compartment");
      }
      of(ext) {
        compartmentLog.ofCalls.push(ext);
        return { compartment: this, ext };
      }
      reconfigure(ext) {
        compartmentLog.reconfigureCalls.push(ext);
        return { compartment: this, ext };
      }
    };
  }
  window.CM = cm;
  return cm;
}

function click(element) {
  element.click();
}

async function setDoc(text) {
  view.state = { doc: { toString: () => text } };
  updateListener?.({ docChanged: true, state: view.state });
  await vi.waitFor(() => expect(document.querySelector(".editor-save-button")?.disabled).toBe(false));
}

async function mount(boot = {}, options = {}) {
  vi.resetModules();
  window.__xwingEditorRoot?.unmount();
  window.__xwingEditorRoot = undefined;
  document.body.innerHTML = `
    <div id="xwing-editor-root"></div>
    <div id="auth-overlay" hidden><h2 id="auth-overlay-title"></h2><p id="auth-overlay-message"></p></div>
    <script id="xwing-editor-bootstrap" type="application/json">${JSON.stringify({ ...baseBoot, ...boot })}</script>
  `;
  window.matchMedia = () => ({ matches: options.reduced ?? true, addEventListener() {}, removeEventListener() {} });
  if (options.storedScheme) {
    const stored = new Map([["mantine-color-scheme-value", options.storedScheme]]);
    vi.stubGlobal("localStorage", {
      getItem: key => stored.get(key) ?? null,
      setItem: (key, value) => stored.set(key, String(value)),
      removeItem: key => stored.delete(key),
    });
  }
  installAnimationFrameStub();
  const cm = installCodeMirror(options);
  await import("../../frontend/src/editor.tsx?editor-coverage");
  // Mantine/Motion rendering after earlier modal mounts can lag the default
  // 1s poll (the React root commits on a later tick under load).
  await vi.waitFor(() => expect(document.querySelector(".editor-app")).not.toBeNull(), { timeout: 5000 });
  await vi.waitFor(() => expect(view).not.toBeNull(), { timeout: 5000 });
  return cm;
}

class SaveXHR {
  static all = [];
  upload = {
    addEventListener: (type, handler) => {
      this.uploadHandlers ??= {};
      this.uploadHandlers[type] = handler;
    },
  };
  listeners = {};
  aborted = false;
  status = 0;
  responseText = "";
  constructor() {
    SaveXHR.all.push(this);
  }
  addEventListener(type, handler) {
    this.listeners[type] = handler;
  }
  removeEventListener() {}
  open(method, url) {
    this.method = method;
    this.url = url;
  }
  abort() {
    this.aborted = true;
    queueMicrotask(() => this.listeners.abort?.());
  }
  send(blob) {
    this.uploadHandlers.loadstart?.();
    const start = Number(new URL(this.url, "http://xwing.test").searchParams.get("offset"));
    const end = start + blob.size;
    queueMicrotask(() => {
      this.uploadHandlers.progress?.({ loaded: blob.size, total: blob.size });
      this.uploadHandlers.load?.();
      this.status = 200;
      this.responseText = JSON.stringify({ ranges: [[0, end]], received: blob.size });
      this.listeners.load?.();
    });
  }
}

function saveFetch({ initStatus = 200, completeStatus = 200, initDetail = "init failed" } = {}) {
  return vi.fn(async (url, init = {}) => {
    const path = String(url);
    if (path.includes("/init")) {
      return {
        ok: initStatus >= 200 && initStatus < 300,
        status: initStatus,
        url: "http://xwing.test/_upload/init",
        json: async () => initStatus >= 300
          ? { detail: initDetail }
          : { upload_id: "save", chunk_size: 4, concurrency: 1, size: 10 },
      };
    }
    if (path.includes("/complete")) {
      return {
        ok: completeStatus >= 200 && completeStatus < 300,
        status: completeStatus,
        url: "http://xwing.test/_upload/save/complete",
        json: async () => completeStatus >= 300
          ? { detail: "complete failed" }
          : { path: "README.md" },
      };
    }
    const status = init.status ?? 200;
    return { ok: status >= 200 && status < 300, status, url: `http://xwing.test${baseBoot.path}` };
  });
}

beforeEach(() => {
  SaveXHR.all = [];
  vi.stubGlobal("XMLHttpRequest", SaveXHR);
  vi.stubGlobal("setTimeout", trackedSetTimeout);
  installAnimationFrameStub();
});

afterEach(() => {
  window.__xwingEditorRoot?.unmount();
  window.__xwingEditorRoot = undefined;
  for (const handle of pendingRealTimers) realClearTimeout(handle);
  pendingRealTimers.clear();
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  document.body.innerHTML = "";
  // Fake-timer uninstall deletes the rAF globals it replaced; passive
  // unmount effects flushed afterwards still call cancelAnimationFrame.
  installAnimationFrameStub();
});

describe("editor coverage edges", () => {
  it("covers each line-ending and the read-only, truncated shell", async () => {
    await mount({ content: "a\r\nb\r\nc" });
    expect(view.focused).toBe(true);
    await mount({ content: "a\rb\rc", extension: "txt", canWrite: false });
    expect(document.body.textContent).toContain("Read-only access");
    expect(document.querySelector(".editor-app")?.textContent).toContain("txt");
    await mount({ content: "a\nb\nc", truncated: true, previewBytes: 1024, totalSize: 2048, cspNonce: "nonce" });
    expect(document.body.textContent).toContain("Showing first 1.0 KB of 2.0 KB");
    expect(view.state.options.extensions.length).toBeGreaterThan(0);
  });

  it("falls back when a language factory is unavailable or throws", async () => {
    await mount({ extension: "unknown" });
    await mount({ extension: "bad" }, { languageThrows: true });
    expect(document.querySelector(".editor-app")).not.toBeNull();
  });

  it("saves small documents and reports failures", async () => {
    const fetchMock = saveFetch();
    vi.stubGlobal("fetch", fetchMock);
    await mount();
    await setDoc("changed");
    click(document.querySelector(".editor-save-button"));
    await vi.waitFor(() => expect(document.querySelector('[role="status"]')?.textContent).toBe("Saved"));

    await setDoc("changed again");
    fetchMock.mockImplementationOnce(async () => ({ ok: false, status: 500, url: "http://xwing.test/README.md" }));
    click(document.querySelector(".editor-save-button"));
    await vi.waitFor(() => expect(document.querySelector('[role="status"]')?.textContent).toBe("Save failed (500)"));

    await setDoc("forbidden");
    fetchMock.mockImplementationOnce(async () => ({
      ok: false,
      status: 403,
      url: "http://xwing.test/README.md",
      json: async () => ({ detail: "Permission denied" }),
    }));
    click(document.querySelector(".editor-save-button"));
    await vi.waitFor(() => expect(document.querySelector('[role="status"]')?.textContent).toBe("You don't have permission for that."));

    await setDoc("auth");
    fetchMock.mockImplementationOnce(async () => ({ ok: false, status: 401, url: "http://xwing.test/README.md" }));
    click(document.querySelector(".editor-save-button"));
    await vi.waitFor(() => expect(document.querySelector(".auth-overlay")).not.toBeNull());
  });

  it("shows the non-Error save fallback", async () => {
    vi.stubGlobal("fetch", vi.fn(async () => { throw "offline"; }));
    await mount();
    await setDoc("changed");
    click(document.querySelector(".editor-save-button"));
    await vi.waitFor(() => expect(document.querySelector('[role="status"]')?.textContent).toBe("Save failed"));
  });

  it("saves a large document through the chunked upload engine", async () => {
    const fetchMock = saveFetch();
    vi.stubGlobal("fetch", fetchMock);
    await mount({ maxChunkBytes: 4 });
    await setDoc("abcdefghij");
    click(document.querySelector(".editor-save-button"));
    await vi.waitFor(() => expect(SaveXHR.all.length).toBeGreaterThanOrEqual(1));
    await vi.waitFor(() => expect(fetchMock.mock.calls.some(([url]) => String(url).includes("/complete"))).toBe(true));
    await vi.waitFor(() => expect(document.querySelector('[role="status"]')?.textContent).toBe("Saved"));
  });

  it("uses the server chunk limit and reports an auth failure from a chunked save", async () => {
    const fetchMock = saveFetch({ initStatus: 403, initDetail: "Authentication required" });
    vi.stubGlobal("fetch", fetchMock);
    await mount({ maxChunkBytes: 4 });
    await setDoc("abcdefghij");
    click(document.querySelector(".editor-save-button"));
    await vi.waitFor(() => expect(document.querySelector('[role="status"]')?.textContent).toBe("Sign-in required"));
    expect(document.querySelector(".auth-overlay")).not.toBeNull();
  });

  it("reports a forbidden chunked save without treating it as sign-in", async () => {
    const fetchMock = saveFetch({ initStatus: 403, initDetail: "Permission denied" });
    vi.stubGlobal("fetch", fetchMock);
    await mount({ maxChunkBytes: 4 });
    await setDoc("abcdefghij");
    click(document.querySelector(".editor-save-button"));
    await vi.waitFor(() => expect(document.querySelector('[role="status"]')?.textContent).toBe("Permission denied"));
    expect(document.querySelector(".auth-overlay")).toBeNull();
  });

  it("owns the search panel, unsaved navigation and logout confirmation", async () => {
    vi.useFakeTimers({ toFake: ["clearImmediate", "clearInterval", "clearTimeout", "Date", "setImmediate", "setInterval", "setTimeout"] });
    const assign = vi.fn();
    vi.stubGlobal("location", {
      href: "http://xwing.test/README.md",
      pathname: "/README.md",
      search: "",
      hash: "",
      assign,
    });
    await mount({}, { reduced: false });
    const panel = document.createElement("div");
    panel.className = "cm-panel cm-search";
    panel.innerHTML = '<input main-field><button name="close"></button>';
    document.querySelector("#editor-canvas").append(panel);
    searchOpen = true;
    const field = panel.querySelector("[main-field]");
    field.focus = vi.fn();
    field.select = vi.fn();
    document.dispatchEvent(new KeyboardEvent("keydown", { key: "f", ctrlKey: true, bubbles: true, cancelable: true }));
    expect(field.focus).toHaveBeenCalled();
    click(panel.querySelector("[name=close]"));
    expect(panel.classList.contains("closing")).toBe(true);
    vi.advanceTimersByTime(160);
    expect(closeCount).toBe(1);

    await setDoc("dirty");
    const unload = new Event("beforeunload", { cancelable: true });
    window.dispatchEvent(unload);
    expect(unload.defaultPrevented).toBe(true);
    document.dispatchEvent(new KeyboardEvent("keydown", { key: "s", ctrlKey: true, bubbles: true, cancelable: true }));
    document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
    await vi.waitFor(() => expect(document.querySelector(".modal")).not.toBeNull());
    click(document.querySelector(".modal button"));
    await vi.waitFor(() => expect(document.querySelector(".modal")).toBeNull());

    searchOpen = true;
    document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
    vi.advanceTimersByTime(160);
    expect(closeCount).toBe(2);
    searchOpen = false;

    document.querySelector("#logout-form").submit = vi.fn();
    click(document.querySelector("#logout-form button"));
    await vi.waitFor(() => expect(document.querySelector(".modal")).not.toBeNull());
    click(document.querySelector(".modal button.danger"));
    await vi.waitFor(() => expect(document.querySelector(".auth-overlay")?.textContent).toContain("Signing out"));
    vi.advanceTimersByTime(1500);
    expect(document.querySelector("#logout-form").submit).toHaveBeenCalled();
  });

  it("leaves a clean editor and reacts to auth redirects", async () => {
    document.body.innerHTML = "";
    await mount();
    document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
    window.dispatchEvent(new Event("xwing:auth-redirect"));
    await vi.waitFor(() => expect(document.querySelector(".auth-overlay")?.textContent).toContain("Session expired"));
    const prevented = new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true });
    prevented.preventDefault();
    document.dispatchEvent(prevented);
    window.__xwingEditorRoot?.unmount();
    expect(view.destroyed).toBe(true);
  });

  it("closes the search panel immediately for reduced motion or without a panel", async () => {
    await mount({}, { reduced: true });
    searchOpen = true;
    document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
    expect(closeCount).toBe(1);
  });

  it("navigates a clean editor and handles missing search fields", async () => {
    vi.useFakeTimers({ toFake: ["clearImmediate", "clearInterval", "clearTimeout", "Date", "setImmediate", "setInterval", "setTimeout"] });
    const assign = vi.fn();
    vi.stubGlobal("location", {
      href: "http://xwing.test/README.md",
      pathname: "/README.md",
      search: "",
      hash: "",
      assign,
    });
    await mount({}, { reduced: false });
    const unload = new Event("beforeunload", { cancelable: true });
    window.dispatchEvent(unload);
    expect(unload.defaultPrevented).toBe(false);
    document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
    vi.advanceTimersByTime(170);
    expect(assign).toHaveBeenCalledWith("/");

    const panel = document.createElement("div");
    panel.className = "cm-panel cm-search";
    document.querySelector("#editor-canvas").append(panel);
    searchOpen = true;
    document.dispatchEvent(new KeyboardEvent("keydown", { key: "f", ctrlKey: true, bubbles: true, cancelable: true }));
    click(document.querySelector("#editor-canvas"));
    expect(closeCount).toBe(0);
  });

  it("treats a login redirect as an auth failure", async () => {
    vi.stubGlobal("fetch", vi.fn(async () => ({ ok: true, status: 200, url: "http://xwing.test/_auth/login" })));
    await mount();
    await setDoc("changed");
    click(document.querySelector(".editor-save-button"));
    await vi.waitFor(() => expect(document.querySelector(".auth-overlay")).not.toBeNull());
  });

  it("saves when the response has no URL and ignores a document click", async () => {
    vi.stubGlobal("fetch", vi.fn(async () => ({ ok: true, status: 200 })));
    await mount();
    await setDoc("changed");
    click(document.querySelector(".editor-save-button"));
    await vi.waitFor(() => expect(document.querySelector('[role="status"]')?.textContent).toBe("Saved"));
    document.dispatchEvent(new MouseEvent("click", { bubbles: true }));
  });

  it("ignores saves while read-only and falls back to the default chunk size", async () => {
    vi.stubGlobal("fetch", saveFetch());
    await mount({ canWrite: false, maxChunkBytes: 0 });
    document.dispatchEvent(new KeyboardEvent("keydown", { key: "s", ctrlKey: true, bubbles: true, cancelable: true }));
    document.dispatchEvent(new KeyboardEvent("keydown", { key: "s", metaKey: true, bubbles: true, cancelable: true }));
    document.dispatchEvent(new KeyboardEvent("keydown", { key: "s", ctrlKey: true, metaKey: true, bubbles: true, cancelable: true }));
    document.dispatchEvent(new KeyboardEvent("keydown", { key: "a", metaKey: true, bubbles: true, cancelable: true }));
    document.dispatchEvent(new KeyboardEvent("keydown", { key: "a", ctrlKey: true, metaKey: true, bubbles: true, cancelable: true }));
    document.dispatchEvent(new KeyboardEvent("keydown", { key: "a", ctrlKey: true, bubbles: true, cancelable: true }));
    document.dispatchEvent(new KeyboardEvent("keydown", { key: "s", bubbles: true, cancelable: true }));
    document.dispatchEvent(new KeyboardEvent("keydown", { key: "a", bubbles: true, cancelable: true }));
    expect(document.querySelector('[role="status"]')?.textContent).not.toBe("Saving…");
  });

  it("uses the handover timing when leaving into the app", async () => {
    vi.useFakeTimers({ toFake: ["clearImmediate", "clearInterval", "clearTimeout", "Date", "setImmediate", "setInterval", "setTimeout"] });
    const assign = vi.fn();
    vi.stubGlobal("location", {
      href: "http://xwing.test/README.md",
      pathname: "/README.md",
      search: "",
      hash: "",
      assign,
    });
    sessionStorage.setItem("xw-handover", String(Date.now()));
    await mount({}, { reduced: false });
    click(document.querySelector(".brand"));
    vi.advanceTimersByTime(200);
    expect(assign).toHaveBeenCalledWith("/");
    sessionStorage.clear();
  });

  it("renders the anonymous shell with the fallback rail label", async () => {
    await mount({ extension: "", user: { name: "guest", authenticated: false } }, { reduced: false });
    expect(document.body.textContent).toContain("anonymous");
    expect(document.querySelector(".editor-lang-badge")?.textContent).toContain("TXT");
    expect(document.querySelector(".editor-back")).not.toBeNull();
    const brand = document.querySelector('a[aria-label="X-wing EDITOR, home"]');
    for (const key of ["ctrlKey", "metaKey", "shiftKey", "altKey"]) {
      brand.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true, [key]: true }));
    }
    brand.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true, button: 1 }));
    expect(document.querySelector(".modal")).toBeNull();
  });

  it("treats a non-envelope upload response as an auth failure", async () => {
    class BadEnvelopeXHR extends SaveXHR {
      send() {
        this.uploadHandlers.loadstart?.();
        queueMicrotask(() => {
          this.uploadHandlers.load?.();
          this.status = 200;
          this.responseText = "not json";
          this.listeners.load?.();
        });
      }
    }
    vi.stubGlobal("XMLHttpRequest", BadEnvelopeXHR);
    vi.stubGlobal("fetch", saveFetch());
    await mount({ maxChunkBytes: 4 });
    await setDoc("abcdefghij");
    click(document.querySelector(".editor-save-button"));
    await vi.waitFor(() => expect(document.querySelector(".auth-overlay")).not.toBeNull());
  });

  it("saves an empty document through the fallback chunk limit", async () => {
    const fetchMock = saveFetch();
    vi.stubGlobal("fetch", fetchMock);
    await mount({ content: "", maxChunkBytes: -1 });
    await setDoc("x");
    click(document.querySelector(".editor-save-button"));
    await vi.waitFor(() => expect(document.querySelector('[role="status"]')?.textContent).toBe("Saved"));
  });

  it("shows the static shell without editor markup", async () => {
    vi.resetModules();
    window.__xwingEditorRoot?.unmount();
    window.__xwingEditorRoot = undefined;
    document.body.innerHTML = '<div id="xwing-editor-root"></div>';
    await import("../../frontend/src/editor.tsx?editor-missing-bootstrap");
    expect(document.querySelector(".editor-app")).toBeNull();
    document.body.innerHTML = `<script id="xwing-editor-bootstrap" type="application/json">${JSON.stringify(baseBoot)}</script>`;
    await import("../../frontend/src/editor.tsx?editor-missing-root");
    expect(document.querySelector(".editor-app")).toBeNull();
  });

  it("renders the notices with motion and ignores a close click when search is closed", async () => {
    await mount({ canWrite: false, truncated: true }, { reduced: false });
    expect(document.querySelector(".editor-notices")).not.toBeNull();
    const panel = document.createElement("div");
    panel.className = "cm-panel cm-search";
    panel.innerHTML = '<button name="close"></button>';
    document.querySelector("#editor-canvas").append(panel);
    searchOpen = false;
    click(panel.querySelector("[name=close]"));
    expect(closeCount).toBe(0);
  });

  it("closes the discard dialog when Escape is pressed again", async () => {
    await mount();
    await setDoc("dirty");
    // Open via the header Back control: the editor's own Escape shortcut is
    // already exercised by the search/leave tests above, and back-to-back
    // document Escape dispatches race earlier mounts' modal listeners.
    click(document.querySelector(".editor-back"));
    await vi.waitFor(() => expect(document.querySelector(".modal")).not.toBeNull(), { timeout: 5000 });
    // The Mantine Modal owns Escape: it cancels (Keep editing) rather than
    // keeping the dialog pinned open as the legacy modal did.
    document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
    await vi.waitFor(() => expect(document.querySelector(".modal")).toBeNull(), { timeout: 5000 });
  });

  it("ignores a discard submit that lands after Escape cancelled the dialog", async () => {
    vi.useFakeTimers({ toFake: ["clearImmediate", "clearInterval", "clearTimeout", "Date", "setImmediate", "setInterval", "setTimeout"] });
    const assign = vi.fn();
    vi.stubGlobal("location", {
      href: "http://xwing.test/README.md",
      pathname: "/README.md",
      search: "",
      hash: "",
      assign,
    });
    await mount({}, { reduced: false });
    await setDoc("dirty");
    document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
    await vi.waitFor(() => expect(document.querySelector(".modal")).not.toBeNull());
    // Cancel: the target clears, but the exiting form stays mounted and
    // clickable until its transition ends.
    document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
    await vi.waitFor(() => expect(document.querySelector("form.modal")).not.toBeNull());
    document.querySelector("form.modal")?.dispatchEvent(new Event("submit", { cancelable: true, bubbles: true }));
    vi.advanceTimersByTime(200);
    expect(assign).not.toHaveBeenCalled();
  });

  it("discards changes and leaves for the folder", async () => {
    vi.useFakeTimers({ toFake: ["clearImmediate", "clearInterval", "clearTimeout", "Date", "setImmediate", "setInterval", "setTimeout"] });
    const assign = vi.fn();
    vi.stubGlobal("location", {
      href: "http://xwing.test/README.md",
      pathname: "/README.md",
      search: "",
      hash: "",
      assign,
    });
    await mount({}, { reduced: false });
    await setDoc("dirty");
    document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
    await vi.waitFor(() => expect(document.querySelector(".modal")).not.toBeNull());
    click(document.querySelector(".modal .button.danger"));
    // The form stays mounted through the exit transition, so a second
    // Discard submit lands while the first leave is in motion; it must
    // not navigate twice.
    click(document.querySelector(".modal .button.danger"));
    vi.advanceTimersByTime(200);
    expect(assign).toHaveBeenCalledTimes(1);
    expect(assign).toHaveBeenCalledWith("/");
  });

  it("handles updates that do not change the document", async () => {
    await mount();
    updateListener?.({ docChanged: false, state: { doc: { toString: () => "changed" } } });

    expect(document.querySelector(".editor-save-button")?.disabled).toBe(true);
  });

  it("falls back when a save error has no detail", async () => {
    vi.stubGlobal("fetch", vi.fn(async () => ({
      ok: false,
      status: 500,
      url: "http://xwing.test/README.md",
      json: async () => ({}),
    })));
    await mount();
    await setDoc("changed");
    click(document.querySelector(".editor-save-button"));

    await vi.waitFor(() => expect(document.querySelector('[role="status"]')?.textContent).toBe("Save failed (500)"));
  });

  it("writes the document's original CRLF line endings", async () => {
    let body;
    vi.stubGlobal("fetch", vi.fn(async (_url, init = {}) => {
      if (init.method === "PUT") body = init.body;
      return { ok: true, status: 200, url: "http://xwing.test/README.md" };
    }));
    await mount({ content: "one\r\ntwo\r\n" });
    await setDoc("left\nright");
    click(document.querySelector(".editor-save-button"));
    await vi.waitFor(() => expect(document.querySelector('[role="status"]')?.textContent).toBe("Saved"));

    expect(body).toBe("left\r\nright");
  });

  it("uses an empty language list when the factory is absent", async () => {
    await mount({ extension: "txt" }, { languageMissing: true });

    expect(document.querySelector(".editor-app")).not.toBeNull();
  });

  it("ignores a second leave request while the first is in motion", async () => {
    vi.useFakeTimers({ toFake: ["clearImmediate", "clearInterval", "clearTimeout", "Date", "setImmediate", "setInterval", "setTimeout"] });
    const assign = vi.fn();
    vi.stubGlobal("location", {
      href: "http://xwing.test/README.md",
      pathname: "/README.md",
      search: "",
      hash: "",
      assign,
    });
    await mount({}, { reduced: false });
    const brand = document.querySelector('a[aria-label="X-wing EDITOR, home"]');
    click(brand);
    await vi.advanceTimersByTimeAsync(0);
    click(brand);
    vi.advanceTimersByTime(200);

    expect(assign).toHaveBeenCalledTimes(1);
  });

  it("submits a clean logout and returns to the folder", async () => {
    vi.useFakeTimers({ toFake: ["clearImmediate", "clearInterval", "clearTimeout", "Date", "setImmediate", "setInterval", "setTimeout"] });
    const assign = vi.fn();
    vi.stubGlobal("location", {
      href: "http://xwing.test/README.md",
      pathname: "/README.md",
      search: "",
      hash: "",
      assign,
    });
    await mount({}, { reduced: true });
    const form = document.querySelector("#logout-form");
    form.submit = vi.fn();
    click(form.querySelector("button"));
    await vi.advanceTimersByTimeAsync(1500);
    expect(form.submit).toHaveBeenCalled();

    click(document.querySelector(".editor-back"));
    await vi.advanceTimersByTimeAsync(0);
    expect(assign).toHaveBeenCalledWith("/");
    vi.useRealTimers();
  });

  it("mounts the compartment theme for the stored scheme at first paint", async () => {
    const dark = await mount({}, { compartmentMode: "works", storedScheme: "dark" });
    expect(compartmentLog.ofCalls.length).toBeGreaterThanOrEqual(1);
    expect(compartmentLog.ofCalls[0]).toBe(dark.oneDark);

    await mount({}, { compartmentMode: "works", storedScheme: "light" });
    expect(compartmentLog.ofCalls.length).toBeGreaterThanOrEqual(1);
    expect(compartmentLog.ofCalls.every(ext => Array.isArray(ext) && ext.length === 0)).toBe(true);
  });

  it("falls back to a direct theme extension when the compartment throws", async () => {
    const dark = await mount({}, { compartmentMode: "throws", storedScheme: "dark" });
    const darkExtensions = view.state.options.extensions;
    expect(darkExtensions.some(ext => Array.isArray(ext) && ext[0] === dark.oneDark)).toBe(true);

    await mount({}, { compartmentMode: "throws", storedScheme: "light" });
    const lightExtensions = view.state.options.extensions;
    expect(lightExtensions.some(ext => Array.isArray(ext) && ext.length === 0)).toBe(true);
  });

  it("mounts the direct theme extension when the bundle has no compartment", async () => {
    const dark = await mount({}, { storedScheme: "dark" });
    expect(view.state.options.extensions.some(ext => Array.isArray(ext) && ext[0] === dark.oneDark)).toBe(true);

    await mount({}, { storedScheme: "light" });
    expect(view.state.options.extensions.some(ext => Array.isArray(ext) && ext.length === 0)).toBe(true);
  });

  it("closes the discard dialog from its overlay and keeps the edits", async () => {
    const assign = vi.fn();
    vi.stubGlobal("location", {
      href: "http://xwing.test/README.md",
      pathname: "/README.md",
      search: "",
      hash: "",
      assign,
    });
    await mount({}, { reduced: false });
    await setDoc("dirty");
    click(document.querySelector(".editor-back"));
    await vi.waitFor(() => expect(document.querySelector(".modal")).not.toBeNull(), { timeout: 5000 });
    click(document.querySelector(".mantine-Overlay-root"));
    await vi.waitFor(() => expect(document.querySelector(".modal")).toBeNull(), { timeout: 5000 });
    expect(document.querySelector(".editor-save-button")?.disabled).toBe(false);
    expect(assign).not.toHaveBeenCalled();
  });

  it("lets an open theme menu own Escape instead of opening the discard dialog", async () => {
    await mount();
    await setDoc("dirty");
    const trigger = document.querySelector('[aria-label="Color theme"]');
    click(trigger);
    await vi.waitFor(() => expect(trigger.getAttribute("aria-expanded")).toBe("true"), { timeout: 5000 });
    // Escape from inside the open menu closes it without the editor also
    // treating the press as "leave": no discard dialog underneath.
    const item = document.querySelector('[role="menuitem"]');
    item.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
    await vi.waitFor(() => expect(trigger.getAttribute("aria-expanded")).toBe("false"), { timeout: 5000 });
    expect(document.querySelector(".modal")).toBeNull();
    await vi.waitFor(() => expect(document.querySelector('[role="menu"]')).toBeNull(), { timeout: 5000 });

    document.body.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
    await vi.waitFor(() => expect(document.querySelector(".modal")).not.toBeNull(), { timeout: 5000 });
  });

  it("completes a save whose editor unmounted while the request was in flight", async () => {
    let releaseFetch;
    const pending = new Promise(resolve => { releaseFetch = resolve; });
    vi.stubGlobal("fetch", vi.fn(async () => pending));
    await mount();
    await setDoc("changed");
    click(document.querySelector(".editor-save-button"));
    await vi.waitFor(() => expect(fetch).toHaveBeenCalled());
    window.__xwingEditorRoot?.unmount();
    window.__xwingEditorRoot = undefined;
    releaseFetch({ ok: true, status: 200, url: "http://xwing.test/README.md" });
    await new Promise(resolve => setTimeout(resolve, 20));
    expect(document.querySelector(".editor-app")).toBeNull();
  });

  it("ignores a search shortcut pressed after the editor unmounted", async () => {
    await mount();
    expect(view).not.toBeNull();
    window.__xwingEditorRoot?.unmount();
    window.__xwingEditorRoot = undefined;
    const event = new KeyboardEvent("keydown", { key: "f", ctrlKey: true, bubbles: true, cancelable: true });
    document.dispatchEvent(event);
    expect(event.defaultPrevented).toBe(false);
    await new Promise(resolve => setTimeout(resolve, 0));
  });
});
