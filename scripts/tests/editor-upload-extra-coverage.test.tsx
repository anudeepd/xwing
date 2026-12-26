import { act } from "../../frontend/node_modules/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  SpeedTracker,
  UploadClient,
  UploadError,
  uploadFile,
} from "../../frontend/src/upload-engine";
import { UploadManager } from "../../frontend/src/upload-manager";
import { theme } from "../../frontend/src/theme";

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
let openCount;

function installCodeMirror(options = {}) {
  const {
    languageThrows = false,
    languageMissing = false,
    missingHighlight = false,
    noTagHelpers = false,
    missingOpenSearchPanel = false,
    highlightThrows = false,
  } = options;
  view = null;
  updateListener = null;
  searchOpen = false;
  closeCount = 0;
  openCount = 0;
  const make = () => ({});
  const tag = {};
  const cm = {
    EditorView: class {
      static editable = { of: make };
      static lineWrapping = {};
      static updateListener = {
        of: (listener) => {
          updateListener = listener;
          return {};
        },
      };
      static cspNonce = { of: make };
      static contentAttributes = { of: make };
      constructor(opts) {
        this.state = opts.state;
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
      create: (opts) => ({ doc: { toString: () => opts.doc }, options: opts }),
      readOnly: { of: make },
    },
    basicSetup: {},
    keymap: { of: make },
    indentWithTab: {},
    HighlightStyle: {
      define: (styles) => {
        if (highlightThrows) throw new Error("bad highlighting");
        return styles;
      },
    },
    syntaxHighlighting: (style) => style,
    tags: new Proxy(tag, {
      get: (_target, key) => {
        if (key === "definition" || key === "special") {
          return noTagHelpers ? undefined : () => tag;
        }
        return tag;
      },
    }),
    langs: languageMissing
      ? {}
      : new Proxy(
          {},
          {
            get: (_target, key) => () => {
              if (languageThrows) throw new Error(`no ${String(key)} language`);
              return { language: key };
            },
          },
        ),
    openSearchPanel: () => {
      openCount += 1;
      searchOpen = true;
      return true;
    },
    searchPanelOpen: () => searchOpen,
    closeSearchPanel: () => {
      closeCount += 1;
      searchOpen = false;
    },
  };
  if (missingHighlight) delete cm.HighlightStyle;
  if (missingOpenSearchPanel) delete cm.openSearchPanel;
  window.CM = cm;
  return cm;
}

function directoryFixture(files = []) {
  return {
    version: 1,
    path: "/",
    breadcrumbs: [{ name: "Home", path: "/" }],
    user: { name: "alice", authenticated: true },
    permissions: { read: true, write: true, delete: true },
    upload: { chunkSize: 1024, parallelDefault: 2 },
    files,
  };
}

function fileEntry(name, path, extra = {}) {
  return {
    name,
    path,
    kind: "file",
    size: 27,
    modified: null,
    editable: true,
    ...extra,
  };
}

function editorFetch(options = {}) {
  const {
    saveStatus = 200,
    saveDetail = undefined,
    saveJsonThrows = false,
    saveUrl = "http://xwing.test/README.md",
    saveResponse = null,
    directory = null,
    initStatus = 200,
    completeStatus = 200,
    initDetail = "init failed",
  } = options;
  return vi.fn(async (url, init = {}) => {
    const path = String(url);
    const method = init.method ?? "GET";
    if (path.includes("/_upload/init")) {
      return {
        ok: initStatus >= 200 && initStatus < 300,
        status: initStatus,
        url: "http://xwing.test/_upload/init",
        json: async () =>
          initStatus >= 300
            ? { detail: initDetail }
            : { upload_id: "save", chunk_size: 4, concurrency: 1, size: 10 },
      };
    }
    if (path.includes("/_upload/complete")) {
      return {
        ok: completeStatus >= 200 && completeStatus < 300,
        status: completeStatus,
        url: "http://xwing.test/_upload/save/complete",
        json: async () =>
          completeStatus >= 300 ? { detail: "complete failed" } : { path: "README.md" },
      };
    }
    if (path === "/_upload/diagnostics") {
      return { ok: true, status: 200, url: path, json: async () => ({}) };
    }
    if (method === "PUT") {
      if (saveResponse) return saveResponse(path, init);
      return {
        ok: saveStatus >= 200 && saveStatus < 300,
        status: saveStatus,
        url: saveUrl,
        json: async () => {
          if (saveJsonThrows) throw new Error("no json");
          if (saveDetail === undefined) return {};
          return typeof saveDetail === "string" ? { detail: saveDetail } : saveDetail;
        },
      };
    }
    const payload = directory ?? directoryFixture([]);
    return {
      ok: true,
      status: 200,
      url: `http://xwing.test${path}`,
      headers: new Headers({ "content-type": "application/vnd.xwing.directory+json" }),
      json: async () => payload,
    };
  });
}

function saveButton() {
  return [...document.querySelectorAll("button")].find(
    (button) => button.textContent?.replace(/\s+/g, "") === "Save",
  );
}

function statusLabel() {
  return document.querySelector(".xw-status-pill")?.getAttribute("aria-label");
}

async function setDoc(text) {
  await act(async () => {
    view.state = { doc: { toString: () => text } };
    updateListener?.({ docChanged: true, state: view.state });
  });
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
  const narrow = Boolean(options.narrow);
  window.matchMedia = (query) => ({
    matches: query.includes("prefers-reduced-motion")
      ? Boolean(options.reduced)
      : query.includes("max-width")
        ? narrow
        : query.includes("min-width")
          ? !narrow
          : false,
    addEventListener() {},
    removeEventListener() {},
  });
  const cm = installCodeMirror(options);
  await act(async () => {
    await import("../../frontend/src/editor.tsx?editor-upload-extra");
  });
  await vi.waitFor(() => expect(document.querySelector(".editor-app")).not.toBeNull());
  await vi.waitFor(() => expect(view).not.toBeNull());
  return cm;
}

function okResponse(body = {}) {
  return {
    ok: true,
    status: 200,
    text: async () => JSON.stringify(body),
    json: async () => body,
  };
}

function response(body, status = 200) {
  return {
    ok: status >= 200 && status < 300,
    status,
    text: async () => (typeof body === "string" ? body : JSON.stringify(body)),
    json: async () => body,
  };
}

function blobOf(size) {
  return new Blob([Uint8Array.from({ length: size }, (_, index) => index & 0xff)]);
}

function initPayload(overrides = {}) {
  return {
    upload_id: "session",
    state: "open",
    size: 8,
    ranges: [],
    chunk_policy: { initial_bytes: 4, max_bytes: 100, max_concurrency: 1 },
    transport_order: ["binary_post", "multipart_post", "binary_put"],
    ack_timeout_ms: 1000,
    ...overrides,
  };
}

class FakeXHR {
  static all = [];
  static throwOnOpen = false;
  status = 0;
  readyState = 0;
  method = "";
  url = "";
  body = null;
  headers = {};
  aborted = false;
  responseText = "";
  withCredentials = false;
  constructor() {
    this.listeners = new Map();
    this.uploadListeners = new Map();
    this.upload = {
      addEventListener: (type, handler) => {
        const list = this.uploadListeners.get(type) ?? [];
        list.push(handler);
        this.uploadListeners.set(type, list);
      },
    };
    FakeXHR.all.push(this);
  }
  addEventListener(type, handler) {
    const list = this.listeners.get(type) ?? [];
    list.push(handler);
    this.listeners.set(type, list);
  }
  removeEventListener() {}
  open(method, url) {
    if (FakeXHR.throwOnOpen) throw new Error("blocked");
    this.method = method;
    this.url = url;
  }
  setRequestHeader(name, value) {
    this.headers[name] = value;
  }
  send(body) {
    this.body = body;
    this.dispatchUpload("loadstart", { loaded: 0 });
  }
  abort() {
    this.aborted = true;
    queueMicrotask(() => this.dispatch("abort"));
  }
  get bodySize() {
    if (this.body instanceof Blob) return this.body.size;
    const file = this.body instanceof FormData ? this.body.get("file") : null;
    return file instanceof Blob ? file.size : 0;
  }
  progress(loaded, total = this.bodySize) {
    this.dispatchUpload("progress", { loaded, total });
  }
  bodySent() {
    this.dispatchUpload("load", { loaded: this.bodySize });
  }
  finish(status, payload = { ranges: [[0, 0]] }) {
    this.status = status;
    this.responseText = typeof payload === "string" ? payload : JSON.stringify(payload);
    this.dispatch("load");
  }
  uploadError() {
    this.dispatchUpload("error", { loaded: 0, total: 0 });
  }
  networkError() {
    this.dispatch("error");
  }
  timeout() {
    this.dispatch("timeout");
  }
  webKitDone(status = 0) {
    this.readyState = 4;
    this.status = status;
    this.dispatch("readystatechange");
  }
  readyStateChange() {
    this.readyState = 0;
    this.dispatch("readystatechange");
  }
  dispatch(type, event) {
    for (const handler of this.listeners.get(type) ?? []) handler(event);
  }
  dispatchUpload(type, event) {
    for (const handler of this.uploadListeners.get(type) ?? []) handler(event);
  }
}

beforeEach(() => {
  FakeXHR.all = [];
  FakeXHR.throwOnOpen = false;
  vi.stubGlobal("XMLHttpRequest", FakeXHR);
});

afterEach(async () => {
  const { resetAuthRedirectForTests } = await import("../../frontend/src/shared.js");
  resetAuthRedirectForTests();
  window.__xwingEditorRoot?.unmount();
  window.__xwingEditorRoot = undefined;
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  document.body.innerHTML = "";
});

describe("editor extra coverage", () => {
  it("covers empty extension, relative path, non-root directory, zero chunk cap, and missing highlighter", async () => {
    vi.stubGlobal(
      "fetch",
      editorFetch({
        saveUrl: "http://xwing.test/README.md",
        directory: directoryFixture([]),
      }),
    );
    await mount(
      {
        extension: "",
        displayPath: "README.md",
        directory: "/notes/",
        maxChunkBytes: 0,
      },
      { missingHighlight: true },
    );
    const footer = document.querySelector(".xw-editor-footer").textContent;
    expect(footer).toContain("/README.md");
    expect(footer).toContain("Text");
    expect(document.querySelector(".xw-editor-back").textContent).toContain("Back to /notes");
    await setDoc("changed");
    await act(async () => saveButton().click());
    await vi.waitFor(() => expect(statusLabel()).toBe("Saved"));
  });

  it("covers missing tag helpers, a CodeMirror without openSearchPanel, and a throwing highlighter", async () => {
    await mount({}, { noTagHelpers: true, missingOpenSearchPanel: true });
    const find = document.querySelector('button[aria-label="Find in file"]');
    await act(async () => find.click());
    expect(openCount).toBe(0);
    expect(document.querySelector(".editor-app")).not.toBeNull();

    await mount({}, { highlightThrows: true });
    expect(document.querySelector(".editor-app")).not.toBeNull();
  });

  it("tracks cursor without lineAt and ignores updates that changed nothing", async () => {
    await mount({ content: "a\nb\nc" });
    await act(async () => {
      updateListener?.({
        docChanged: false,
        selectionSet: false,
        state: { doc: { toString: () => "a\nb\nc" } },
      });
    });
    await act(async () => {
      updateListener?.({
        docChanged: false,
        selectionSet: true,
        state: {
          doc: { toString: () => "a\nb\nc" },
          selection: { main: { anchor: 0, head: 3 } },
        },
      });
    });
    await vi.waitFor(() =>
      expect(document.querySelector(".xw-editor-footer").textContent).toContain("Ln 2, Col 2"),
    );
  });

  it("tracks keyboard focus ring transitions through it", async () => {
    await mount({}, { reduced: false });
    const canvas = document.querySelector("#editor-canvas");
    await act(async () => {
      document.dispatchEvent(new KeyboardEvent("keydown", { key: "Tab", bubbles: true }));
    });
    await act(async () => {
      canvas.dispatchEvent(new FocusEvent("focusin", { bubbles: true }));
    });
    expect(canvas.style.outline).toContain("2px solid");

    const child = document.createElement("div");
    canvas.append(child);
    await act(async () => {
      canvas.dispatchEvent(new FocusEvent("focusout", { bubbles: true, relatedTarget: child }));
    });
    expect(canvas.style.outline).toContain("2px solid");

    await act(async () => {
      canvas.dispatchEvent(new FocusEvent("focusout", { bubbles: true, relatedTarget: null }));
    });
    expect(canvas.style.outline).not.toContain("2px solid");

    await act(async () => {
      canvas.dispatchEvent(new Event("pointerdown", { bubbles: true }));
    });
    await act(async () => {
      canvas.dispatchEvent(new FocusEvent("focusin", { bubbles: true }));
    });
    expect(canvas.style.outline).not.toContain("2px solid");
  });

  it("handles Ctrl+F focusing the find field, Escape closing search, and the closing animation guard", async () => {
    const assign = vi.fn();
    vi.stubGlobal("location", {
      ...window.location,
      assign,
      href: "http://xwing.test/README.md?edit",
    });
    await mount({}, { reduced: false });
    const find = document.querySelector('button[aria-label="Find in file"]');
    await act(async () => find.click());
    expect(openCount).toBe(1);

    // Close without a panel: immediate close path.
    const escape = new KeyboardEvent("keydown", {
      key: "Escape",
      bubbles: true,
      cancelable: true,
    });
    await act(async () => {
      document.dispatchEvent(escape);
    });
    expect(escape.defaultPrevented).toBe(true);
    expect(closeCount).toBe(1);
    expect(assign).not.toHaveBeenCalled();

    // Ctrl+F focuses the field, and Meta+F takes the same route.
    await act(async () => find.click());
    const panel = document.createElement("div");
    panel.className = "cm-panel cm-search";
    panel.innerHTML = '<input main-field value="needle">';
    document.querySelector("#editor-canvas").append(panel);
    const field = panel.querySelector("input");
    const ctrlF = new KeyboardEvent("keydown", {
      key: "F",
      ctrlKey: true,
      bubbles: true,
      cancelable: true,
    });
    await act(async () => {
      document.dispatchEvent(ctrlF);
    });
    expect(ctrlF.defaultPrevented).toBe(true);
    expect(document.activeElement).toBe(field);

    const metaF = new KeyboardEvent("keydown", {
      key: "f",
      metaKey: true,
      bubbles: true,
      cancelable: true,
    });
    await act(async () => {
      document.dispatchEvent(metaF);
    });
    expect(metaF.defaultPrevented).toBe(true);

    // Condition matches but no field is present.
    field.remove();
    const noField = new KeyboardEvent("keydown", {
      key: "f",
      ctrlKey: true,
      bubbles: true,
      cancelable: true,
    });
    await act(async () => {
      document.dispatchEvent(noField);
    });
    expect(noField.defaultPrevented).toBe(false);

    // First Escape starts the animated close; a second Escape while closing
    // must not leave because the search panel is still reported open.
    const firstEscape = new KeyboardEvent("keydown", {
      key: "Escape",
      bubbles: true,
      cancelable: true,
    });
    await act(async () => {
      document.dispatchEvent(firstEscape);
    });
    expect(panel.classList.contains("closing")).toBe(true);
    const secondEscape = new KeyboardEvent("keydown", {
      key: "Escape",
      bubbles: true,
      cancelable: true,
    });
    await act(async () => {
      document.dispatchEvent(secondEscape);
    });
    expect(assign).not.toHaveBeenCalled();
    await vi.waitFor(() => expect(closeCount).toBe(2), { timeout: 1000 });
  });

  it("maps save error bodies, login proxy redirects, and an empty error message", async () => {
    const assign = vi.fn();
    vi.stubGlobal("location", {
      ...window.location,
      assign,
      href: "http://xwing.test/README.md?edit",
    });
    const fetchMock = editorFetch();
    vi.stubGlobal("fetch", fetchMock);
    await mount();
    await setDoc("detail");
    fetchMock.mockImplementationOnce(async () => ({
      ok: false,
      status: 500,
      url: "http://xwing.test/README.md",
      json: async () => ({ detail: "boom" }),
    }));
    await act(async () => saveButton().click());
    await vi.waitFor(() => expect(statusLabel()).toBe("boom"));

    await setDoc("empty detail");
    fetchMock.mockImplementationOnce(async () => ({
      ok: false,
      status: 500,
      url: "http://xwing.test/README.md",
      json: async () => ({}),
    }));
    await act(async () => saveButton().click());
    await vi.waitFor(() => expect(statusLabel()).toBe("Save failed (500)"));

    await setDoc("relative url fallback");
    fetchMock.mockImplementationOnce(async () => ({
      ok: false,
      status: 500,
      url: "",
      json: async () => ({ detail: "relative" }),
    }));
    await act(async () => saveButton().click());
    await vi.waitFor(() => expect(statusLabel()).toBe("relative"));

    await setDoc("login page");
    fetchMock.mockImplementationOnce(async () => ({
      ok: true,
      status: 200,
      url: "http://xwing.test/_auth/login",
      json: async () => ({ detail: "sign in" }),
    }));
    await act(async () => saveButton().click());
    await vi.waitFor(() => expect(document.querySelector(".auth-overlay")).not.toBeNull());

    // Empty error message falls back to the Save failed label.
    await mount();
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => {
        throw new Error("");
      }),
    );
    await setDoc("empty error");
    await act(async () => saveButton().click());
    await vi.waitFor(() => expect(statusLabel()).toBe("Save failed"));
  });

  it("uses CRLF when saving, supports Ctrl/Meta+S, and respects read-only save", async () => {
    const fetchMock = editorFetch();
    vi.stubGlobal("fetch", fetchMock);
    await mount({ content: "a\r\nb\r\nc" });
    await setDoc("x\ny");
    const saveShortcut = new KeyboardEvent("keydown", {
      key: "S",
      ctrlKey: true,
      bubbles: true,
      cancelable: true,
    });
    await act(async () => {
      document.dispatchEvent(saveShortcut);
    });
    await vi.waitFor(() => expect(statusLabel()).toBe("Saved"));
    expect(saveShortcut.defaultPrevented).toBe(true);
    const putCall = fetchMock.mock.calls.find(([, init]) => init?.method === "PUT");
    expect(putCall?.[1]?.body).toBe("x\r\ny");

    await setDoc("again");
    const metaSave = new KeyboardEvent("keydown", {
      key: "s",
      metaKey: true,
      bubbles: true,
      cancelable: true,
    });
    await act(async () => {
      document.dispatchEvent(metaSave);
    });
    await vi.waitFor(() => expect(statusLabel()).toBe("Saved"));

    await mount({ canWrite: false });
    await act(async () => {
      document.dispatchEvent(
        new KeyboardEvent("keydown", { key: "s", ctrlKey: true, bubbles: true, cancelable: true }),
      );
    });
    expect(document.querySelector(".auth-overlay")).toBeNull();
  });

  it("guards beforeunload until navigation begins", async () => {
    const assign = vi.fn();
    vi.stubGlobal("location", {
      ...window.location,
      assign,
      href: "http://xwing.test/README.md?edit",
    });
    await mount({}, { reduced: true });
    const cleanUnload = new Event("beforeunload", { cancelable: true });
    window.dispatchEvent(cleanUnload);
    expect(cleanUnload.defaultPrevented).toBe(false);

    await setDoc("changed");
    const dirtyUnload = new Event("beforeunload", { cancelable: true });
    window.dispatchEvent(dirtyUnload);
    expect(dirtyUnload.defaultPrevented).toBe(true);

    const back = document.querySelector(".xw-editor-back");
    await act(async () => back.click());
    await vi.waitFor(() => expect(document.querySelector(".mantine-Modal-content")).not.toBeNull());
    const discard = [...document.querySelectorAll(".mantine-Modal-content button")].find(
      (button) => button.textContent.trim() === "Discard changes",
    );
    await act(async () => discard.click());
    await vi.waitFor(() => expect(document.querySelector(".mantine-Modal-content")).toBeNull());
    const leavingUnload = new Event("beforeunload", { cancelable: true });
    window.dispatchEvent(leavingUnload);
    expect(leavingUnload.defaultPrevented).toBe(false);
    await vi.waitFor(() => expect(assign).toHaveBeenCalledWith("/"));
  });

  it("ignores a second navigation request while leaving", async () => {
    const assign = vi.fn();
    vi.stubGlobal("location", {
      ...window.location,
      assign,
      href: "http://xwing.test/README.md?edit",
    });
    await mount({}, { reduced: true });
    const back = document.querySelector(".xw-editor-back");
    await act(async () => back.click());
    await act(async () => back.click());
    await vi.waitFor(() => expect(assign).toHaveBeenCalledWith("/"));
    await new Promise((resolve) => window.setTimeout(resolve, 10));
    expect(assign).toHaveBeenCalledTimes(1);
  });

  it("tolerates a missing editor state during Escape", async () => {
    const assign = vi.fn();
    vi.stubGlobal("location", {
      ...window.location,
      assign,
      href: "http://xwing.test/README.md?edit",
    });
    await mount({}, { reduced: true });
    view.state = undefined;
    await act(async () => {
      document.dispatchEvent(
        new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }),
      );
    });
    await vi.waitFor(() => expect(assign).toHaveBeenCalledWith("/"));
  });

  it("guards modified clicks on both back controls and navigates from the compact control", async () => {
    const assign = vi.fn();
    vi.stubGlobal("location", {
      ...window.location,
      assign,
      href: "http://xwing.test/notes/README.md?edit",
    });
    await mount(
      {
        directory: "/notes",
        path: "/notes/README.md",
        filename: "README.md",
        displayPath: "/notes/README.md",
      },
      { reduced: true },
    );
    const wideBack = document.querySelector(".xw-editor-back");
    const compactBack = document.querySelector('a[aria-label="Back to /notes"]');
    for (const init of [
      { metaKey: true },
      { ctrlKey: true },
      { shiftKey: true },
      { altKey: true },
      { button: 1 },
    ]) {
      const modified = new MouseEvent("click", { bubbles: true, cancelable: true, ...init });
      await act(async () => wideBack.dispatchEvent(modified));
      expect(modified.defaultPrevented).toBe(false);
      const compactModified = new MouseEvent("click", { bubbles: true, cancelable: true, ...init });
      await act(async () => compactBack.dispatchEvent(compactModified));
      expect(compactModified.defaultPrevented).toBe(false);
      expect(document.querySelector(".mantine-Modal-content")).toBeNull();
    }
    await act(async () => compactBack.click());
    await vi.waitFor(() => expect(assign).toHaveBeenCalledWith("/notes"));
  });

  it("skips navigation when the addressed back target is empty", async () => {
    const assign = vi.fn();
    vi.stubGlobal("location", {
      ...window.location,
      assign,
      href: "http://xwing.test/README.md?edit",
    });
    await mount({ directory: "", displayPath: "/README.md" });
    await setDoc("changed");
    const back = document.querySelector(".xw-editor-back");
    await act(async () => back.click());
    await vi.waitFor(() => expect(document.querySelector(".mantine-Modal-content")).not.toBeNull());
    const discard = [...document.querySelectorAll(".mantine-Modal-content button")].find(
      (button) => button.textContent.trim() === "Discard changes",
    );
    await act(async () => discard.click());
    await vi.waitFor(() => expect(document.querySelector(".mantine-Modal-content")).toBeNull());
    expect(assign).not.toHaveBeenCalled();
  });

  it("renders narrow drawer navigation, folder actions, active item, and extension icons", async () => {
    const fetchMock = editorFetch({
      directory: directoryFixture([
        fileEntry("README.md", "/README.md"),
        fileEntry("notes.txt", "/notes.txt"),
        fileEntry("LICENSE", "/LICENSE"),
        fileEntry("image.png", "/image.png", { editable: false }),
      ]),
    });
    vi.stubGlobal("fetch", fetchMock);
    await mount({}, { narrow: true });
    const toggle = document.querySelector('button[aria-label="Toggle folder files"]');
    expect(toggle.getAttribute("aria-expanded")).toBe("false");
    expect(toggle.getAttribute("aria-controls")).toBe("folder-files-drawer");
    await act(async () => toggle.click());
    await vi.waitFor(() =>
      expect(document.querySelector(".xw-folder-files-list")?.textContent).toContain("notes.txt"),
    );
    expect(document.querySelector(".xw-folder-files-list").textContent).not.toContain("image.png");

    const license = [...document.querySelectorAll(".xw-folder-file")].find(
      (link) => link.textContent === "LICENSE",
    );
    expect(license.querySelector("svg").getAttribute("class")).toContain("file-text");
    const current = document.querySelector('.xw-folder-file[aria-current="page"]');
    await act(async () => current.click());
    expect(document.querySelector(".mantine-Modal-content")).toBeNull();

    const close = document.querySelector('button[aria-label="Close folder files"]');
    await act(async () => close.click());
    await vi.waitFor(() => expect(document.querySelector(".xw-folder-files-list")).toBeNull());

    const more = document.querySelector('button[aria-label="More actions"]');
    await act(async () => more.click());
    await vi.waitFor(() => expect(document.querySelector('[role="menu"]')).not.toBeNull());
    const folderItem = [...document.querySelectorAll('[role="menuitem"]')].find((item) =>
      item.textContent?.includes("Folder files"),
    );
    await act(async () => folderItem.click());
    await vi.waitFor(() => expect(document.querySelector(".xw-folder-files-list")).not.toBeNull());

    const overlay = document.querySelector(".mantine-Drawer-overlay");
    expect(overlay).not.toBeNull();
    await act(async () => {
      overlay.dispatchEvent(new MouseEvent("mousedown", { bubbles: true }));
      overlay.dispatchEvent(new MouseEvent("click", { bubbles: true }));
    });
    await vi.waitFor(() => expect(document.querySelector(".xw-folder-files-list")).toBeNull());
  });

  it("shows the empty folder message when no siblings exist", async () => {
    vi.stubGlobal("fetch", editorFetch({ directory: directoryFixture([]) }));
    await mount();
    await vi.waitFor(() =>
      expect(document.querySelector(".xw-folder-files-list").textContent).toContain(
        "No other files",
      ),
    );
  });

  it("does not mount when the bootstrap element is missing", async () => {
    vi.resetModules();
    document.body.innerHTML = '<div id="xwing-editor-root"></div>';
    window.__xwingEditorRoot = undefined;
    await import("../../frontend/src/editor.tsx?editor-upload-no-bootstrap");
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(window.__xwingEditorRoot).toBeUndefined();
    expect(document.querySelector(".editor-app")).toBeNull();
  });

  it("skips window setup when the module loads without a window global", async () => {
    // Dependencies stay cached from prior mounts; only the editor entry is
    // re-evaluated with window unavailable, mimicking a server import.
    document.body.innerHTML = "";
    const descriptor = Object.getOwnPropertyDescriptor(globalThis, "window");
    try {
      Object.defineProperty(globalThis, "window", {
        configurable: true,
        writable: true,
        value: undefined,
      });
      await import("../../frontend/src/editor.tsx?editor-upload-ssr");
    } finally {
      if (descriptor) Object.defineProperty(globalThis, "window", descriptor);
      else delete globalThis.window;
    }
    expect(document.querySelector(".editor-app")).toBeNull();
  });
});

describe("upload engine extra coverage", () => {
  it("tracks sliding-window speed and handles edge samples", () => {
    const now = vi.spyOn(Date, "now");
    now.mockReturnValue(0);
    const tracker = new SpeedTracker();
    expect(tracker.speed()).toBe(0);
    tracker.sample(100);
    expect(tracker.speed()).toBe(0);
    tracker.sample(200);
    expect(tracker.speed()).toBe(0);
    now.mockReturnValue(1000);
    tracker.sample(300);
    expect(tracker.speed()).toBeCloseTo(200);

    now.mockReturnValue(0);
    const short = new SpeedTracker(500);
    short.sample(500);
    now.mockReturnValue(1000);
    short.sample(100);
    expect(short.speed()).toBe(0);
    now.mockReturnValue(2000);
    short.sample(1000);
    expect(short.speed()).toBeCloseTo(900);
  });

  it("reads a response that exposes neither text nor JSON", async () => {
    const fetchImpl = vi.fn(async () => ({ ok: false, status: 503 }));
    const client = new UploadClient({ fetchImpl });
    await expect(client._requestJson("/init")).rejects.toMatchObject({
      status: 503,
      retryable: true,
    });
  });

  it("cancels server sessions with and without a client signal", async () => {
    const fetchImpl = vi.fn(async () => response({}, 204));
    const client = new UploadClient({ fetchImpl });
    await client.cancel("session/1");
    expect(fetchImpl).toHaveBeenCalledWith("/_upload/session%2F1", {
      method: "DELETE",
      signal: undefined,
    });
    const controller = new AbortController();
    const withSignal = new UploadClient({ fetchImpl, signal: controller.signal });
    await withSignal.cancel("abc");
    expect(fetchImpl).toHaveBeenLastCalledWith("/_upload/abc", {
      method: "DELETE",
      signal: controller.signal,
    });
    fetchImpl.mockRejectedValueOnce(new Error("offline"));
    await expect(client.cancel("x")).resolves.toBeUndefined();
  });

  it("rejects a 200 HTML page from a chunk proxy", async () => {
    FakeXHR.all = [];
    const fetchImpl = vi.fn(async () => response({}));
    const client = new UploadClient({ fetchImpl });
    const promise = client.sendChunk("abc", 0, blobOf(4), "d".repeat(64), "binary_post");
    FakeXHR.all[0].finish(200, "<html>sign in</html>");
    await expect(promise).rejects.toMatchObject({
      code: "AUTH_REQUIRED",
      retryable: false,
      status: 200,
    });
  });

  it("reports a chunk connection failure before bytes moved", async () => {
    const client = new UploadClient({ fetchImpl: vi.fn(async () => response({})) });
    const promise = client.sendChunk("abc", 0, blobOf(4), "d".repeat(64), "binary_post");
    FakeXHR.all.at(-1).networkError();
    await expect(promise).rejects.toMatchObject({
      message: "The proxy dropped the upload request",
      code: "TRANSPORT_DROPPED",
      transport: "binary_post",
    });
  });

  it("ignores a WebKit readyState timeout once the request has settled", async () => {
    vi.useFakeTimers();
    const client = new UploadClient({ fetchImpl: vi.fn(async () => response({})) });
    const promise = client.sendChunk("abc", 0, blobOf(4), "d".repeat(64), "binary_post");
    const xhr = FakeXHR.all.at(-1);
    xhr.webKitDone();
    xhr.finish(200, { ranges: [[0, 4]] });
    await vi.advanceTimersByTimeAsync(0);
    await expect(promise).resolves.toMatchObject({ ranges: [[0, 4]] });
  });

  it("aborts an in-flight chunk when the caller's signal fires", async () => {
    const controller = new AbortController();
    const client = new UploadClient({ fetchImpl: vi.fn(async () => response({})) });
    const promise = client.sendChunk("abc", 0, blobOf(4), "d".repeat(64), "binary_post", {
      signal: controller.signal,
    });
    const xhr = FakeXHR.all.at(-1);
    controller.abort();
    await expect(promise).rejects.toMatchObject({ code: "ABORTED" });
    expect(xhr.aborted).toBe(true);
  });

  it("cancels before sending a window when setup aborts", async () => {
    const controller = new AbortController();
    const client = {
      initWithRetry: vi.fn(async () => {
        controller.abort();
        return initPayload();
      }),
      sendChunk: vi.fn(),
      status: vi.fn(),
      complete: vi.fn(),
    };
    await expect(
      uploadFile({
        client,
        file: blobOf(8),
        destDir: "/",
        uploadKey: "abort-setup",
        signal: controller.signal,
      }),
    ).rejects.toMatchObject({ code: "ABORTED" });
    expect(client.sendChunk).not.toHaveBeenCalled();
  });
});

describe("upload manager extra coverage", () => {
  function managerWith(fetcher) {
    const manager = new UploadManager(
      fetcher,
      (callback) => {
        queueMicrotask(() => callback(0));
        return 1;
      },
      vi.fn(),
    );
    return manager;
  }

  it("cancels a server session and publishes retry transport", async () => {
    const fetcher = vi.fn(async (url) => {
      const path = String(url);
      if (path.includes("/init")) return okResponse(initPayload({ size: 4 }));
      if (path === "/_upload/diagnostics") return okResponse({});
      return okResponse({ path: "a.txt", size: 4, verified: true });
    });
    const manager = managerWith(fetcher);
    const sendChunk = vi.spyOn(UploadClient.prototype, "sendChunk").mockImplementation(
      (_id, _offset, _blob, _digest, _transport, handlers = {}) =>
        new Promise((_resolve, reject) => {
          handlers.signal?.addEventListener("abort", () =>
            reject(new UploadError("Upload cancelled", { code: "ABORTED" })),
          );
        }),
    );
    manager.add([new File(["abcd"], "a.txt")], "/", 1024);
    await vi.waitFor(() => expect(sendChunk).toHaveBeenCalled());
    const id = manager.getSnapshot().items[0].id;
    manager.cancel(id);
    await vi.waitFor(() =>
      expect(fetcher).toHaveBeenCalledWith(
        "/_upload/session",
        expect.objectContaining({ method: "DELETE" }),
      ),
    );
    await vi.waitFor(() => expect(manager.getSnapshot().items[0].status).toBe("cancelled"));
    sendChunk.mockRestore();
  });

  it("publishes retry transport and falls back to a non-string diagnostic protocol", async () => {
    const fetcher = vi.fn(async (url) => {
      const path = String(url);
      if (path.includes("/init")) return okResponse(initPayload({ size: 5 }));
      if (path.includes("/complete")) return okResponse({ path: "a.txt", size: 5, verified: true });
      if (path === "/_upload/diagnostics") return okResponse({});
      return okResponse({});
    });
    const manager = managerWith(fetcher);
    const snapshots = [];
    manager.subscribe(() => snapshots.push(manager.getSnapshot()));
    let calls = 0;
    const sendChunk = vi.spyOn(UploadClient.prototype, "sendChunk").mockImplementation(async () => {
      calls += 1;
      if (calls === 1) {
        throw new UploadError("proxy blocked", { code: "TRANSPORT_DROPPED", retryable: true });
      }
      return { ranges: [[0, 5]], received: 5, transport: "multipart_post", protocol: 7 };
    });
    manager.add([new File(["hello"], "a.txt")], "/", 1024);
    await vi.waitFor(() => expect(manager.getSnapshot().items[0]?.status).toBe("completed"));
    sendChunk.mockRestore();
    expect(
      snapshots.some(
        (snapshot) =>
          snapshot.items[0]?.status === "retrying" &&
          snapshot.items[0]?.transport === "multipart_post",
      ),
    ).toBe(true);
    const diagnostic = fetcher.mock.calls.find(
      ([url, init]) => String(url) === "/_upload/diagnostics" && init?.method === "POST",
    );
    expect(JSON.parse(String(diagnostic?.[1]?.body))).toMatchObject({
      protocol: 7,
      transport: "multipart_post",
    });
  });

  it("publishes diagnostic transport and falls back to a null protocol", async () => {
    const fetcher = vi.fn(async (url) => {
      const path = String(url);
      if (path.includes("/init")) return okResponse(initPayload({ size: 5 }));
      if (path.includes("/complete")) return okResponse({ path: "a.txt", size: 5, verified: true });
      if (path === "/_upload/diagnostics") return okResponse({});
      return okResponse({});
    });
    const manager = managerWith(fetcher);
    const sendChunk = vi
      .spyOn(UploadClient.prototype, "sendChunk")
      .mockResolvedValue({ ranges: [[0, 5]], received: 5, transport: "binary_post" });
    manager.add([new File(["hello"], "a.txt")], "/", 1024);
    await vi.waitFor(() => expect(manager.getSnapshot().items[0]?.status).toBe("completed"));
    sendChunk.mockRestore();
    const diagnostic = fetcher.mock.calls.find(
      ([url, init]) => String(url) === "/_upload/diagnostics" && init?.method === "POST",
    );
    expect(JSON.parse(String(diagnostic?.[1]?.body))).toMatchObject({
      protocol: null,
      transport: "binary_post",
    });
  });
});

describe("theme extra coverage", () => {
  it("styles violet outline controls with scheme-safe tokens", () => {
    const result = theme.variantColorResolver({
      color: "violet",
      variant: "outline",
      theme,
    });
    expect(result.border).toContain("violet-outline");
    expect(result.color).toBe("var(--mantine-color-violet-light-color)");
  });
});
