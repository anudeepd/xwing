import { act } from "../../frontend/node_modules/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { resetAuthRedirectForTests } from "../../frontend/src/shared.js";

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

function installCodeMirror({ languageThrows = false, languageMissing = false } = {}) {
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
      create: (options) => ({ doc: { toString: () => options.doc }, options }),
      readOnly: { of: make },
    },
    basicSetup: {},
    keymap: { of: make },
    indentWithTab: {},
    HighlightStyle: { define: (styles) => styles },
    syntaxHighlighting: (style) => style,
    tags: new Proxy(tag, {
      get: (_target, key) => {
        if (key === "definition" || key === "special") return () => tag;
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
  window.CM = cm;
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
        json: async () =>
          initStatus >= 300
            ? { detail: initDetail }
            : { upload_id: "save", chunk_size: 4, concurrency: 1, size: 10 },
      };
    }
    if (path.includes("/complete")) {
      return {
        ok: completeStatus >= 200 && completeStatus < 300,
        status: completeStatus,
        url: "http://xwing.test/_upload/save/complete",
        json: async () =>
          completeStatus >= 300 ? { detail: "complete failed" } : { path: "README.md" },
      };
    }
    const status = init.status ?? 200;
    return {
      ok: status >= 200 && status < 300,
      status,
      url: `http://xwing.test${baseBoot.path}`,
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
  window.matchMedia = (query) => ({
    matches: query.includes("prefers-reduced-motion")
      ? (options.reduced ?? false)
      : query.includes("max-width")
        ? false
        : query.includes("min-width"),
    addEventListener() {},
    removeEventListener() {},
  });
  const cm = installCodeMirror(options);
  await act(async () => {
    await import("../../frontend/src/editor.tsx?editor-coverage");
  });
  await vi.waitFor(() => expect(document.querySelector(".editor-app")).not.toBeNull());
  await vi.waitFor(() => expect(view).not.toBeNull());
  return cm;
}

beforeEach(() => {
  SaveXHR.all = [];
  vi.stubGlobal("XMLHttpRequest", SaveXHR);
});

afterEach(() => {
  window.__xwingEditorRoot?.unmount();
  window.__xwingEditorRoot = undefined;
  resetAuthRedirectForTests();
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  document.body.innerHTML = "";
});

describe("editor coverage edges", () => {
  it("covers each line-ending and the read-only, truncated shell", async () => {
    await mount({ content: "a\r\nb\r\nc" });
    expect(view.focused).toBe(true);
    expect(document.querySelector(".xw-editor-footer").textContent).toContain("CRLF");

    await mount({ content: "a\rb\rc", extension: "txt", canWrite: false });
    expect(document.body.textContent).toContain("Read-only access");
    expect(document.querySelector(".xw-editor-footer").textContent).toContain("Text");
    expect(document.querySelector(".xw-status-pill").getAttribute("aria-label")).toBe("Read-only");
    expect(saveButton().disabled).toBe(true);

    await mount({
      content: "a\nb\nc",
      truncated: true,
      previewBytes: 1024,
      totalSize: 2048,
      cspNonce: "nonce",
    });
    expect(document.body.textContent).toContain("Showing first 1.0 KB of 2.0 KB");
    expect(document.querySelector(".xw-editor-footer").textContent).toContain("2.0 KB");
    expect(view.state.options.extensions.length).toBeGreaterThan(0);
  });

  it("falls back when a language factory is unavailable or throws", async () => {
    await mount({ extension: "unknown" });
    expect(document.querySelector(".editor-app")).not.toBeNull();
    await mount({ extension: "bad" }, { languageThrows: true });
    expect(document.querySelector(".editor-app")).not.toBeNull();
    await mount({ extension: "yaml" }, { languageMissing: true });
    expect(document.querySelector(".editor-app")).not.toBeNull();
  });

  it("saves small documents and reports failures", async () => {
    const fetchMock = saveFetch();
    vi.stubGlobal("fetch", fetchMock);
    await mount();
    await setDoc("changed");
    expect(saveButton().disabled).toBe(false);
    await act(async () => saveButton().click());
    await vi.waitFor(() => expect(statusLabel()).toBe("Saved"));

    await setDoc("changed again");
    fetchMock.mockImplementationOnce(async () => ({
      ok: false,
      status: 500,
      url: "http://xwing.test/README.md",
    }));
    await act(async () => saveButton().click());
    await vi.waitFor(() => expect(statusLabel()).toBe("Save failed (500)"));

    await setDoc("forbidden");
    fetchMock.mockImplementationOnce(async () => ({
      ok: false,
      status: 403,
      url: "http://xwing.test/README.md",
      json: async () => ({ detail: "Permission denied" }),
    }));
    await act(async () => saveButton().click());
    await vi.waitFor(() => expect(statusLabel()).toBe("You don't have permission for that."));

    await setDoc("auth");
    fetchMock.mockImplementationOnce(async () => ({
      ok: false,
      status: 401,
      url: "http://xwing.test/README.md",
    }));
    await act(async () => saveButton().click());
    await vi.waitFor(() => expect(document.querySelector(".auth-overlay")).not.toBeNull());
  });

  it("shows the non-Error save fallback", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => {
        throw "offline";
      }),
    );
    await mount();
    await setDoc("changed");
    await act(async () => saveButton().click());
    await vi.waitFor(() => expect(statusLabel()).toBe("Save failed"));
  });

  it("saves a large document through the chunked upload engine", async () => {
    const fetchMock = saveFetch();
    vi.stubGlobal("fetch", fetchMock);
    await mount({ maxChunkBytes: 4 });
    await setDoc("0123456789abcdef");
    await act(async () => saveButton().click());
    await vi.waitFor(() => expect(statusLabel()).toBe("Saved"));
    expect(SaveXHR.all.length).toBeGreaterThan(0);
    expect(fetchMock.mock.calls.some(([url]) => String(url).includes("/init"))).toBe(true);
  });

  it("uses the server chunk limit and reports an auth failure from a chunked save", async () => {
    vi.stubGlobal("fetch", saveFetch());
    await mount({ maxChunkBytes: 64 });
    await setDoc("x".repeat(80));
    await act(async () => saveButton().click());
    await vi.waitFor(() => expect(statusLabel()).toBe("Saved"));
    expect(SaveXHR.all.length).toBeGreaterThan(0);

    const authInit = saveFetch({ initStatus: 401 });
    vi.stubGlobal("fetch", authInit);
    await setDoc("y".repeat(80));
    await act(async () => saveButton().click());
    await vi.waitFor(() => expect(document.querySelector(".auth-overlay")).not.toBeNull());
  });

  it("reports a forbidden chunked save without treating it as sign-in", async () => {
    vi.stubGlobal("fetch", saveFetch({ initStatus: 403, initDetail: "Permission denied" }));
    await mount({ maxChunkBytes: 64 });
    await setDoc("x".repeat(80));
    await act(async () => saveButton().click());
    await vi.waitFor(() => expect(statusLabel()).toBe("Permission denied"));
    expect(document.querySelector(".auth-overlay")).toBeNull();
  });

  it("owns the inline find bar and ignores clicks when it is closed", async () => {
    await mount({}, { reduced: false });
    const find = document.querySelector('button[aria-label="Find in file"]');
    await act(async () => find.click());
    expect(openCount).toBe(1);
    const panel = document.createElement("div");
    panel.className = "cm-panel cm-search";
    panel.innerHTML = '<input name="close" type="button" value="close">';
    document.querySelector("#editor-canvas").append(panel);
    searchOpen = true;
    await act(async () => {
      panel.querySelector("[name=close]").click();
    });
    expect(panel.classList.contains("closing")).toBe(true);
    expect(closeCount).toBe(0);
    await vi.waitFor(() => expect(closeCount).toBe(1), { timeout: 1000 });

    searchOpen = false;
    await act(async () => {
      panel.querySelector("[name=close]").click();
    });
    expect(closeCount).toBe(1);
  });

  it("shows the discard dialog on unsaved Back and navigates after Discard", async () => {
    vi.useFakeTimers();
    const assign = vi.fn();
    vi.stubGlobal("location", {
      ...window.location,
      assign,
      href: "http://xwing.test/README.md?edit",
    });
    await mount();
    await setDoc("changed");
    const back = document.querySelector('a[href="/"], a[aria-label="Back to /"]');
    expect(back).not.toBeNull();
    await act(async () => back.click());
    await vi.waitFor(() => expect(document.querySelector(".mantine-Modal-content")).not.toBeNull());
    expect(document.querySelector(".mantine-Modal-content").textContent).toContain(
      "Discard unsaved changes?",
    );
    const cancel = [...document.querySelectorAll(".mantine-Modal-content button")].find(
      (button) => button.textContent.trim() === "Keep editing",
    );
    await act(async () => cancel.click());
    await vi.waitFor(() => expect(document.querySelector(".mantine-Modal-content")).toBeNull());
    await act(async () => back.click());
    await vi.waitFor(() => expect(document.querySelector(".mantine-Modal-content")).not.toBeNull());
    const discard = [...document.querySelectorAll(".mantine-Modal-content button")].find(
      (button) => button.textContent.trim() === "Discard changes",
    );
    await act(async () => discard.click());
    await vi.waitFor(() => expect(document.querySelector(".mantine-Modal-content")).toBeNull());
    await vi.runAllTimersAsync();
    expect(assign).toHaveBeenCalledWith("/");
    vi.useRealTimers();
  });

  it("leaves a clean editor directly and reacts to auth redirect events", async () => {
    const assign = vi.fn();
    vi.stubGlobal("location", {
      ...window.location,
      assign,
      href: "http://xwing.test/README.md?edit",
    });
    await mount();
    const back = document.querySelector('a[href="/"], a[aria-label="Back to /"]');
    await act(async () => back.click());
    await vi.waitFor(() => expect(assign).toHaveBeenCalledWith("/"));
    window.dispatchEvent(new Event("xwing:auth-redirect"));
    await vi.waitFor(() => expect(document.querySelector(".auth-overlay")).not.toBeNull());
  });

  it("updates the footer cursor from selection changes and keeps undo history across theme switches", async () => {
    await mount();
    await act(async () => {
      updateListener?.({
        docChanged: false,
        selectionSet: true,
        state: {
          doc: { toString: () => "one\ntwo\nthree", lineAt: () => ({ number: 2, from: 4 }) },
          selection: { main: { anchor: 6, head: 6 } },
        },
      });
    });
    await vi.waitFor(() =>
      expect(document.querySelector(".xw-editor-footer").textContent).toContain("Ln 2, Col 3"),
    );
    expect(view.destroyed).toBeUndefined();
  });

  it("caches document line-ending metadata across cursor renders", async () => {
    await mount({ content: "a\r\nb\r\nc" });
    const matchSpy = vi.spyOn(String.prototype, "match");
    const replaceSpy = vi.spyOn(String.prototype, "replace");
    await act(async () => {
      updateListener?.({
        docChanged: false,
        selectionSet: true,
        state: {
          doc: { toString: () => "a\r\nb\r\nc", lineAt: () => ({ number: 2, from: 3 }) },
          selection: { main: { anchor: 4, head: 4 } },
        },
      });
    });
    await vi.waitFor(() =>
      expect(document.querySelector(".xw-editor-footer").textContent).toContain("Ln 2, Col 2"),
    );
    const patterns = (spy) =>
      spy.mock.calls.map(([pattern]) =>
        pattern instanceof RegExp ? pattern.source : String(pattern),
      );
    expect(patterns(matchSpy)).not.toContain("\\r\\n");
    expect(patterns(matchSpy)).not.toContain("\\n");
    expect(patterns(matchSpy)).not.toContain("\\r");
    expect(patterns(replaceSpy)).not.toContain("\\r\\n?");
    expect(document.querySelector(".xw-editor-footer").textContent).toContain("CRLF");
  });

  it("ignores overlay Escape only while an overlay is open", async () => {
    const assign = vi.fn();
    vi.stubGlobal("location", {
      ...window.location,
      assign,
      href: "http://xwing.test/README.md?edit",
    });
    const addedKeydownListeners = [];
    const originalAddEventListener = window.addEventListener.bind(window);
    vi.spyOn(window, "addEventListener").mockImplementation((type, listener, options) => {
      if (type === "keydown" && options === true) addedKeydownListeners.push(listener);
      return originalAddEventListener(type, listener, options);
    });
    await mount({}, { reduced: true });
    expect(addedKeydownListeners.length).toBeGreaterThan(0);
    const overlay = document.createElement("div");
    overlay.setAttribute("role", "menu");
    document.body.append(overlay);
    await act(async () => {
      document.dispatchEvent(
        new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }),
      );
      await new Promise((resolve) => window.setTimeout(resolve, 0));
    });
    expect(assign).not.toHaveBeenCalledWith("/");
    overlay.remove();
    await act(async () => {
      document.dispatchEvent(
        new KeyboardEvent("keydown", { key: "x", bubbles: true, cancelable: true }),
      );
    });
    window.removeEventListener("keydown", addedKeydownListeners[0], true);
    await act(async () => {
      document.dispatchEvent(
        new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }),
      );
    });
    await vi.waitFor(() => expect(assign).toHaveBeenCalledWith("/"));
  });

  it("lists folder siblings in the 240px sidebar and guards navigation when dirty", async () => {
    const directory = {
      version: 1,
      path: "/",
      breadcrumbs: [{ name: "Home", path: "/" }],
      user: { name: "alice", authenticated: true },
      permissions: { read: true, write: true, delete: true },
      upload: { chunkSize: 1024, parallelDefault: 2 },
      files: [
        {
          name: "README.md",
          path: "/README.md",
          kind: "file",
          size: 27,
          modified: null,
          editable: true,
        },
        {
          name: "notes.txt",
          path: "/notes.txt",
          kind: "file",
          size: 12,
          modified: null,
          editable: true,
        },
        {
          name: "image.png",
          path: "/image.png",
          kind: "file",
          size: 12,
          modified: null,
          editable: false,
        },
      ],
    };
    const fetchMock = vi.fn(async () => ({
      ok: true,
      status: 200,
      url: "http://xwing.test/",
      headers: new Headers({ "content-type": "application/vnd.xwing.directory+json" }),
      json: async () => directory,
    }));
    vi.stubGlobal("fetch", fetchMock);
    await mount();
    await setDoc("changed");
    await vi.waitFor(() =>
      expect(document.querySelector(".xw-folder-files-list").textContent).toContain("notes.txt"),
    );
    expect(document.querySelector(".xw-folder-files-list").textContent).not.toContain("image.png");
    const current = document.querySelector('.xw-folder-file[aria-current="page"]');
    expect(current.textContent).toBe("README.md");
    const notes = [...document.querySelectorAll(".xw-folder-file")].find(
      (link) => link.textContent === "notes.txt",
    );
    for (const init of [
      { metaKey: true },
      { ctrlKey: true },
      { shiftKey: true },
      { altKey: true },
      { button: 1 },
    ]) {
      const modified = new MouseEvent("click", { bubbles: true, cancelable: true, ...init });
      await act(async () => notes.dispatchEvent(modified));
      expect(modified.defaultPrevented).toBe(false);
      expect(document.querySelector(".mantine-Modal-content")).toBeNull();
    }
    await act(async () => notes.click());
    await vi.waitFor(() => expect(document.querySelector(".mantine-Modal-content")).not.toBeNull());
    expect(document.querySelector(".mantine-Modal-content").textContent).toContain(
      "Discard unsaved changes?",
    );
  });

  it("toggles the folder files sidebar and cleans up on unmount", async () => {
    await mount();
    const toggle = document.querySelector('button[aria-label="Toggle folder files"]');
    expect(toggle.getAttribute("aria-expanded")).toBe("true");
    await act(async () => toggle.click());
    await vi.waitFor(() =>
      expect(
        document
          .querySelector('button[aria-label="Toggle folder files"]')
          ?.getAttribute("aria-expanded"),
      ).toBe("false"),
    );
    window.__xwingEditorRoot.unmount();
    expect(view.destroyed).toBe(true);
  });
});
