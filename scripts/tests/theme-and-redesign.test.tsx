import { act, createElement, type ReactElement } from "../../frontend/node_modules/react";
import { createRoot, type Root } from "../../frontend/node_modules/react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import {
  applyStoredScheme,
  COLOR_SCHEME_STORAGE_KEY,
  isStoredScheme,
  resolveScheme,
  syncThemeColor,
  type SchemeTarget,
} from "../../frontend/src/color-scheme";
import { AppHeader } from "../../frontend/src/components/AppHeader";
import { ErrorDetails, type PermissionDetails } from "../../frontend/src/components/ErrorDetails";
import { Providers } from "../../frontend/src/providers";
import { ThemeToggle } from "../../frontend/src/theme-toggle";
import type { EditorBootstrap } from "../../frontend/src/features/editor/EditorWorkspace";
import { OverviewView } from "../../frontend/src/features/admin/OverviewView";

(globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let prefersDark = false;
let storage = new Map<string, string>();
let roots: Root[] = [];

function stubMatchMedia(): void {
  window.matchMedia = ((query: string) => ({
    matches: query.includes("prefers-color-scheme: dark")
      ? prefersDark
      : query.includes("prefers-reduced-motion"),
    media: query,
    onchange: null,
    addListener: () => undefined,
    removeListener: () => undefined,
    addEventListener: () => undefined,
    removeEventListener: () => undefined,
    dispatchEvent: () => false,
  })) as unknown as typeof window.matchMedia;
}

function stubStorage(): void {
  storage = new Map<string, string>();
  vi.stubGlobal("localStorage", {
    getItem: (key: string) => (storage.has(key) ? storage.get(key)! : null),
    setItem: (key: string, value: string) => {
      storage.set(key, String(value));
    },
    removeItem: (key: string) => {
      storage.delete(key);
    },
    clear: () => storage.clear(),
  });
}

function installAnimationFrameStub(): void {
  globalThis.requestAnimationFrame = ((callback: FrameRequestCallback) =>
    setTimeout(() => callback(Date.now()), 0)) as unknown as typeof requestAnimationFrame;
  globalThis.cancelAnimationFrame = ((handle: number) => clearTimeout(handle)) as unknown as typeof cancelAnimationFrame;
}

beforeEach(() => {
  prefersDark = false;
  stubMatchMedia();
  stubStorage();
  installAnimationFrameStub();
  globalThis.ResizeObserver = class {
    observe(): void {}
    unobserve(): void {}
    disconnect(): void {}
  };
  Element.prototype.scrollIntoView = () => undefined;
  document.body.innerHTML = "";
  document.documentElement.removeAttribute("data-mantine-color-scheme");
});

afterEach(async () => {
  for (const root of roots) {
    await act(async () => root.unmount());
  }
  roots = [];
  const editorWindow = window as unknown as { __xwingEditorRoot?: { unmount(): void }; CM?: unknown };
  editorWindow.__xwingEditorRoot?.unmount();
  editorWindow.__xwingEditorRoot = undefined;
  editorWindow.CM = undefined;
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  document.body.innerHTML = "";
  document.documentElement.removeAttribute("data-mantine-color-scheme");
});

async function render(element: ReactElement): Promise<HTMLElement> {
  const container = document.createElement("div");
  document.body.append(container);
  const root = createRoot(container);
  roots.push(root);
  await act(async () => {
    root.render(element);
  });
  return container;
}

async function click(element: HTMLElement): Promise<void> {
  await act(async () => {
    element.click();
  });
}

function findByText(container: ParentNode, selector: string, text: string): HTMLElement | undefined {
  return [...container.querySelectorAll<HTMLElement>(selector)].find((candidate) =>
    candidate.textContent?.includes(text),
  );
}

async function openThemeMenu(container: ParentNode): Promise<void> {
  const trigger = container.querySelector<HTMLElement>('[aria-label="Color theme"]');
  expect(trigger).not.toBeNull();
  await click(trigger!);
  await vi.waitFor(
    () => expect(findByText(container, '[role="menuitem"]', "Dark")).not.toBeUndefined(),
    { timeout: 3000 },
  );
}

function schemeAttribute(): string | null {
  return document.documentElement.getAttribute("data-mantine-color-scheme");
}

describe("color-scheme bootstrap", () => {
  it("resolves explicit, auto, missing and unrecognised stored values", () => {
    expect(resolveScheme("light", true)).toBe("light");
    expect(resolveScheme("light", false)).toBe("light");
    expect(resolveScheme("dark", true)).toBe("dark");
    expect(resolveScheme("dark", false)).toBe("dark");
    expect(resolveScheme("auto", true)).toBe("dark");
    expect(resolveScheme("auto", false)).toBe("light");
    expect(resolveScheme(null, true)).toBe("dark");
    expect(resolveScheme(null, false)).toBe("light");
    expect(resolveScheme("bogus", true)).toBe("dark");
    expect(resolveScheme("bogus", false)).toBe("light");
    expect(resolveScheme("", false)).toBe("light");
  });

  it("recognises only the three stored schemes", () => {
    expect(isStoredScheme("light")).toBe(true);
    expect(isStoredScheme("dark")).toBe(true);
    expect(isStoredScheme("auto")).toBe(true);
    expect(isStoredScheme("bogus")).toBe(false);
    expect(isStoredScheme("")).toBe(false);
    expect(isStoredScheme(null)).toBe(false);
    expect(isStoredScheme(undefined)).toBe(false);
  });

  it("applies the resolved scheme to an explicit target and returns it", () => {
    const written: Array<[string, string]> = [];
    const target: SchemeTarget = {
      setAttribute: (name, value) => {
        written.push([name, value]);
      },
    };
    expect(applyStoredScheme("dark", false, target)).toBe("dark");
    expect(applyStoredScheme("auto", true, target)).toBe("dark");
    expect(applyStoredScheme("auto", false, target)).toBe("light");
    expect(applyStoredScheme(null, true, target)).toBe("dark");
    expect(written).toEqual([
      ["data-mantine-color-scheme", "dark"],
      ["data-mantine-color-scheme", "dark"],
      ["data-mantine-color-scheme", "light"],
      ["data-mantine-color-scheme", "dark"],
    ]);
  });

  it("reads the stored value by default and writes to the document element", () => {
    storage.set(COLOR_SCHEME_STORAGE_KEY, "dark");
    expect(applyStoredScheme()).toBe("dark");
    expect(schemeAttribute()).toBe("dark");
    expect(applyStoredScheme("light")).toBe("light");
    expect(schemeAttribute()).toBe("light");
  });

  it("falls back to the OS preference when storage throws", () => {
    vi.stubGlobal("localStorage", {
      getItem: () => {
        throw new Error("storage denied");
      },
      setItem: () => undefined,
      removeItem: () => undefined,
    });
    const written: string[] = [];
    const target: SchemeTarget = {
      setAttribute: (_name, value) => {
        written.push(value);
      },
    };
    prefersDark = true;
    stubMatchMedia();
    expect(() => applyStoredScheme(undefined, undefined, target)).not.toThrow();
    expect(written).toEqual(["dark"]);
    prefersDark = false;
    stubMatchMedia();
    expect(applyStoredScheme(undefined, undefined, target)).toBe("light");
  });

  it("never breaks when the target rejects the attribute", () => {
    const target: SchemeTarget = {
      setAttribute: () => {
        throw new Error("read-only target");
      },
    };
    expect(() => applyStoredScheme("dark", false, target)).not.toThrow();
    expect(applyStoredScheme("dark", false, target)).toBe("dark");
  });

  it("falls back to light when reading the OS preference throws", () => {
    window.matchMedia = (() => {
      throw new Error("media unavailable");
    }) as unknown as typeof window.matchMedia;
    const written: string[] = [];
    const target: SchemeTarget = {
      setAttribute: (_name, value) => {
        written.push(value);
      },
    };
    expect(applyStoredScheme(undefined, undefined, target)).toBe("light");
    expect(written).toEqual(["light"]);
  });

  it("syncs the theme colour through every minimal-DOM shape", () => {
    interface FakeMeta {
      attrs: Map<string, string>;
      setAttribute: (name: string, value: string) => void;
      removeAttribute: (name: string) => void;
    }
    const fakeMeta = (): FakeMeta => {
      const attrs = new Map<string, string>();
      return {
        attrs,
        setAttribute: (name, value) => {
          attrs.set(name, value);
        },
        removeAttribute: (name) => {
          attrs.delete(name);
        },
      };
    };
    const asDocument = (doc: unknown): Document => doc as Document;

    // No document, and a document with no head, are safe no-ops.
    expect(() => syncThemeColor(null, "dark")).not.toThrow();
    expect(() => syncThemeColor(asDocument({ head: null }), "dark")).not.toThrow();

    // A head that cannot insert still receives the meta through appendChild,
    // and a throwing insertBefore falls through the same way.
    for (const insertBefore of [undefined, () => {
      throw new Error("insert refused");
    }]) {
      const meta = fakeMeta();
      const appendChild = vi.fn();
      const head = { firstChild: null, insertBefore, appendChild };
      const doc = asDocument({
        head,
        querySelector: () => null,
        createElement: () => meta,
      });
      syncThemeColor(doc, "dark");
      expect(appendChild).toHaveBeenCalledWith(meta);
      expect(meta.attrs.get("content")).toBe("#080b12");
    }

    // A document without querySelector, or one whose lookup throws, still
    // creates the meta instead of breaking bootstrap.
    for (const querySelector of [undefined, () => {
      throw new Error("lookup refused");
    }]) {
      const meta = fakeMeta();
      const insertBefore = vi.fn();
      const head = { firstChild: null, insertBefore, appendChild: vi.fn() };
      const doc = asDocument({ head, querySelector, createElement: () => meta });
      syncThemeColor(doc, "light");
      expect(insertBefore).toHaveBeenCalledWith(meta, null);
      expect(meta.attrs.get("content")).toBe("#f7f6fa");
    }

    // Without createElement there is nowhere for a new meta to come from.
    const head = { firstChild: null, insertBefore: vi.fn(), appendChild: vi.fn() };
    syncThemeColor(asDocument({ head, querySelector: () => null }), "dark");
    expect(head.appendChild).not.toHaveBeenCalled();
  });
});

describe("ThemeToggle", () => {
  it("switches Light, Dark and System with attribute, storage and checkmark", async () => {
    const container = await render(createElement(Providers, null, createElement(ThemeToggle)));
    await vi.waitFor(() => expect(schemeAttribute()).toBe("light"), { timeout: 3000 });

    await openThemeMenu(container);
    expect(findByText(container, '[role="menuitem"]', "System")?.getAttribute("aria-current")).toBe("true");
    expect(findByText(container, '[role="menuitem"]', "System")?.querySelector(".tabler-icon-check")).not.toBeNull();
    expect(findByText(container, '[role="menuitem"]', "Light")?.querySelector(".tabler-icon-check")).toBeNull();

    await click(findByText(container, '[role="menuitem"]', "Dark")!);
    await vi.waitFor(() => expect(schemeAttribute()).toBe("dark"), { timeout: 3000 });
    expect(storage.get(COLOR_SCHEME_STORAGE_KEY)).toBe("dark");

    await openThemeMenu(container);
    expect(findByText(container, '[role="menuitem"]', "Dark")?.getAttribute("aria-current")).toBe("true");
    expect(findByText(container, '[role="menuitem"]', "Dark")?.querySelector(".tabler-icon-check")).not.toBeNull();
    expect(findByText(container, '[role="menuitem"]', "Light")?.getAttribute("aria-current")).toBeNull();

    await click(findByText(container, '[role="menuitem"]', "Light")!);
    await vi.waitFor(() => expect(schemeAttribute()).toBe("light"), { timeout: 3000 });
    expect(storage.get(COLOR_SCHEME_STORAGE_KEY)).toBe("light");

    await openThemeMenu(container);
    await click(findByText(container, '[role="menuitem"]', "System")!);
    await vi.waitFor(() => expect(storage.get(COLOR_SCHEME_STORAGE_KEY)).toBe("auto"), { timeout: 3000 });
    // System follows the (light) OS preference here.
    expect(schemeAttribute()).toBe("light");

    await openThemeMenu(container);
    expect(findByText(container, '[role="menuitem"]', "System")?.getAttribute("aria-current")).toBe("true");
    expect(findByText(container, '[role="menuitem"]', "System")?.querySelector(".tabler-icon-check")).not.toBeNull();
  });

  it("follows a dark OS preference while on System", async () => {
    prefersDark = true;
    stubMatchMedia();
    const container = await render(createElement(Providers, null, createElement(ThemeToggle)));
    await vi.waitFor(() => expect(schemeAttribute()).toBe("dark"), { timeout: 3000 });
    const trigger = container.querySelector('[aria-label="Color theme"]');
    expect(trigger?.querySelector(".tabler-icon-moon")).not.toBeNull();
    expect(trigger?.querySelector(".tabler-icon-sun")).toBeNull();
  });

  it("creates the active theme-colour meta when none exists yet", async () => {
    const container = await render(createElement(Providers, null, createElement(ThemeToggle)));
    await vi.waitFor(() => expect(schemeAttribute()).toBe("light"), { timeout: 3000 });
    document.querySelector('meta[name="theme-color"][data-xw-active="true"]')?.remove();

    await openThemeMenu(container);
    await click(findByText(container, '[role="menuitem"]', "Dark")!);
    await vi.waitFor(() => expect(schemeAttribute()).toBe("dark"), { timeout: 3000 });

    const meta = document.querySelector<HTMLMetaElement>('meta[name="theme-color"][data-xw-active="true"]');
    expect(meta).not.toBeNull();
    expect(meta?.getAttribute("content")).toBe("#080b12");
    expect(document.head.firstElementChild).toBe(meta);
  });

  it("switches scheme without a head to sync", async () => {
    const container = await render(createElement(Providers, null, createElement(ThemeToggle)));
    await vi.waitFor(() => expect(schemeAttribute()).toBe("light"), { timeout: 3000 });
    const head = document.head;
    head.remove();
    try {
      await openThemeMenu(container);
      await click(findByText(container, '[role="menuitem"]', "Dark")!);
      await vi.waitFor(() => expect(schemeAttribute()).toBe("dark"), { timeout: 3000 });
      await vi.waitFor(() => expect(storage.get(COLOR_SCHEME_STORAGE_KEY)).toBe("dark"), { timeout: 3000 });
    } finally {
      document.documentElement.prepend(head);
    }
  });
});

describe("Providers CSP posture", () => {
  it("injects zero style tags", async () => {
    const container = await render(
      createElement(Providers, null, createElement("div", null, "hello")),
    );
    await vi.waitFor(() => expect(container.textContent).toContain("hello"), { timeout: 3000 });
    expect(document.querySelectorAll("style")).toHaveLength(0);
    expect(schemeAttribute()).toBe("light");
  });

  it("injects zero style tags for the overview metric grid", async () => {
    const container = await render(
      createElement(
        Providers,
        null,
        createElement(OverviewView, {
          metrics: {
            configured_users: 2,
            active_users: 1,
            activity_events: 6,
            active_window_minutes: 5,
            storage: { files: 2, bytes: 36 },
            trash: { items: 3, bytes: 36 },
          },
        }),
      ),
    );
    await vi.waitFor(() => expect(container.querySelector(".metric-card")).not.toBeNull(), { timeout: 3000 });
    expect(document.querySelectorAll("style")).toHaveLength(0);
  });
});

describe("AppHeader", () => {
  it("renders brand, context badge, plain user and the sign-out form", async () => {
    const container = await render(
      createElement(
        Providers,
        null,
        createElement(AppHeader, { context: "FILES", user: { name: "alice", authenticated: true } }),
      ),
    );
    const brand = container.querySelector('a.brand');
    expect(brand?.getAttribute("aria-label")).toBe("X-wing FILES, home");
    expect(brand?.textContent).toContain("X-wing");
    expect(container.querySelector(".brand-context")?.textContent).toBe("FILES");
    expect(container.querySelector(".account-inline")?.textContent).toContain("alice");
    expect(container.querySelector(".account-trigger")).toBeNull();
    const form = container.querySelector<HTMLFormElement>("#logout-form");
    expect(form).not.toBeNull();
    expect(form?.getAttribute("method")).toBe("post");
    expect(form?.getAttribute("action")).toBe("/_auth/logout");
    expect(form?.querySelector("button")?.textContent).toBe("Sign out");
    expect(container.querySelector('[aria-label="Color theme"]')).not.toBeNull();
  });

  it("opens the admin account menu with the current page marked", async () => {
    const container = await render(
      createElement(
        Providers,
        null,
        createElement(AppHeader, {
          context: "FILES",
          user: { name: "alice", authenticated: true },
          isAdmin: true,
          currentPage: "files",
        }),
      ),
    );
    const trigger = container.querySelector<HTMLButtonElement>(".account-trigger");
    expect(trigger).not.toBeNull();
    expect(trigger?.textContent).toContain("alice");
    expect(trigger?.getAttribute("aria-expanded")).toBe("false");
    expect(container.querySelector("#account-menu")).toBeNull();

    await click(trigger!);
    await vi.waitFor(() => expect(container.querySelector("#account-menu")).not.toBeNull(), { timeout: 3000 });
    expect(trigger?.getAttribute("aria-expanded")).toBe("true");
    const filesLink = findByText(container, "#account-menu a", "Files");
    const adminLink = findByText(container, "#account-menu a", "Admin panel");
    expect(filesLink?.getAttribute("href")).toBe("/");
    expect(filesLink?.getAttribute("aria-current")).toBe("page");
    expect(adminLink?.getAttribute("href")).toBe("/admin");
    expect(adminLink?.getAttribute("aria-current")).toBeNull();

    await act(async () => {
      document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
    });
    await vi.waitFor(() => expect(container.querySelector("#account-menu")).toBeNull(), { timeout: 3000 });
    expect(document.activeElement).toBe(trigger);
  });

  it("accepts the admin bootstrap's bare username string", async () => {
    const container = await render(
      createElement(
        Providers,
        null,
        createElement(AppHeader, { context: "ADMIN", user: "admin", isAdmin: true }),
      ),
    );
    await click(container.querySelector<HTMLElement>(".account-trigger")!);
    await vi.waitFor(() => expect(container.querySelector("#account-menu")).not.toBeNull(), { timeout: 3000 });
    expect(findByText(container, "#account-menu a", "Admin panel")?.getAttribute("aria-current")).toBe("page");
    expect(findByText(container, "#account-menu a", "Files")?.getAttribute("aria-current")).toBeNull();
    expect(container.querySelector(".brand-context")?.textContent).toBe("ADMIN");
  });

  it("renders the anonymous state without a sign-out form", async () => {
    const container = await render(
      createElement(
        Providers,
        null,
        createElement(AppHeader, { context: "FILES", user: { name: "guest", authenticated: false } }),
      ),
    );
    expect(container.querySelector(".anonymous-label")?.textContent).toBe("anonymous");
    expect(container.querySelector("#logout-form")).toBeNull();
    expect(container.querySelector(".account-trigger")).toBeNull();
    expect(container.textContent).not.toContain("guest");
  });

  it("keeps plain username text on the editor surface even for admins", async () => {
    const container = await render(
      createElement(
        Providers,
        null,
        createElement(AppHeader, {
          context: "EDITOR",
          user: { name: "alice", authenticated: true },
          isAdmin: true,
        }),
      ),
    );
    expect(container.querySelector(".brand-context")?.textContent).toBe("EDITOR");
    expect(container.querySelector(".account-trigger")).toBeNull();
    expect(container.querySelector(".account-inline")?.textContent).toContain("alice");
    expect(container.querySelector("#logout-form")).not.toBeNull();
  });

  it("derives authentication from a named user object without the flag", async () => {
    const container = await render(
      createElement(Providers, null, createElement(AppHeader, { context: "FILES", user: { name: "alice" } })),
    );
    expect(container.querySelector(".account-inline")?.textContent).toContain("alice");
    expect(container.querySelector("#logout-form")).not.toBeNull();
    expect(container.querySelector(".anonymous-label")).toBeNull();
  });

  it("omits the theme toggle when the caller hides it", async () => {
    const container = await render(
      createElement(
        Providers,
        null,
        createElement(AppHeader, {
          context: "FILES",
          user: { name: "alice", authenticated: true },
          showThemeToggle: false,
        }),
      ),
    );
    expect(container.querySelector('[aria-label="Color theme"]')).toBeNull();
    expect(container.querySelector(".account-inline")?.textContent).toContain("alice");
  });
});

const permissionDetails: PermissionDetails = {
  operation: "Delete",
  requirement: "Write and execute permission on the parent folder.",
  reason: "The xwing process account lacks write permission on the parent /.",
  process: { user: "frdvapp", group: "shared", groups: ["shared"] },
  nodes: [
    {
      role: "Target",
      path: "/alpha.txt",
      requires: ["write", "execute"],
      exists: true,
      kind: "file",
      owner: "alice",
      group: "shared",
      mode: "0444",
      symbolic: "-r--r--r--",
      access: { read: true, write: false, execute: true },
    },
    {
      role: "Parent",
      path: "/",
      requires: [],
      exists: false,
    },
  ],
};

describe("ErrorDetails", () => {
  it("renders nothing without diagnostics", async () => {
    const container = await render(createElement(ErrorDetails, { details: undefined }));
    expect(container.innerHTML).toBe("");
    expect(container.querySelector(".error-details")).toBeNull();
  });

  it("renders populated permission diagnostics collapsed by default", async () => {
    const container = await render(createElement(ErrorDetails, { details: permissionDetails }));
    const details = container.querySelector<HTMLDetailsElement>(".error-details");
    expect(details).not.toBeNull();
    expect(details?.open).toBe(false);
    expect(container.querySelector("summary")?.textContent).toBe("Technical details");
    const text = container.textContent ?? "";
    expect(text).toContain("Delete");
    expect(text).toContain("Write and execute permission on the parent folder.");
    expect(text).toContain("lacks write permission");
    expect(text).toContain("frdvapp · shared");
    expect(text).toContain("/alpha.txt");
    expect(text).toContain("alice");
    expect(text).toContain("0444");
    expect(text).toContain("-r--r--r--");
    expect(text).toContain("read yes · write no · execute yes");
    expect(text).toContain("write + execute");
    expect(text).toContain("Missing");
    expect(text).toContain("Target");
    expect(text).toContain("Parent");
  });
});

const ONE_DARK = { sentinel: "one-dark-theme" };

interface MockDispatchSpec {
  effects?: { compartment: unknown; ext: unknown };
}

class MockCompartment {
  ofCalls: unknown[] = [];
  reconfigureCalls: unknown[] = [];

  of(ext: unknown): { compartment: MockCompartment; ext: unknown } {
    this.ofCalls.push(ext);
    return { compartment: this, ext };
  }

  reconfigure(ext: unknown): { compartment: MockCompartment; ext: unknown } {
    this.reconfigureCalls.push(ext);
    return { compartment: this, ext };
  }
}

class MockEditorView {
  static instances: MockEditorView[] = [];
  static editable = { of: (value: boolean) => ({ editable: value }) };
  static lineWrapping = { lineWrapping: true };
  static updateListener = { of: (_listener: unknown) => ({ updateListener: true }) };
  static cspNonce = { of: (value: string) => ({ cspNonce: value }) };
  static contentAttributes = { of: (value: Record<string, string>) => ({ contentAttributes: value }) };

  state: unknown;
  dispatches: MockDispatchSpec[] = [];
  focused = false;
  destroyed = false;

  constructor(options: { state: unknown }) {
    this.state = options.state;
    MockEditorView.instances.push(this);
  }

  focus(): void {
    this.focused = true;
  }

  destroy(): void {
    this.destroyed = true;
  }

  dispatch(spec: MockDispatchSpec): void {
    this.dispatches.push(spec);
  }
}

const editorBoot: EditorBootstrap = {
  path: "/note.txt",
  directory: "/",
  filename: "note.txt",
  displayPath: "/note.txt",
  extension: "txt",
  content: "hello\n",
  truncated: false,
  totalSize: 6,
  previewBytes: 6,
  user: { name: "alice", authenticated: true },
  canWrite: true,
  maxChunkBytes: 1024,
  cspNonce: "",
  authIdleTimeout: 0,
};

describe("EditorWorkspace colour-scheme switching", () => {
  it("reconfigures the CodeMirror theme live via the Compartment", async () => {
    const compartment = new MockCompartment();
    MockEditorView.instances = [];
    (window as unknown as { CM: unknown }).CM = {
      EditorView: MockEditorView,
      EditorState: {
        create: (options: { doc: string }) => ({
          doc: { toString: () => options.doc },
          options,
        }),
        readOnly: { of: (value: boolean) => ({ readOnly: value }) },
      },
      basicSetup: {},
      keymap: { of: () => ({}) },
      indentWithTab: {},
      oneDark: ONE_DARK,
      Compartment: class {
        of(ext: unknown): unknown {
          return compartment.of(ext);
        }
        reconfigure(ext: unknown): unknown {
          return compartment.reconfigure(ext);
        }
      },
      searchPanelOpen: () => false,
      closeSearchPanel: () => false,
      langs: {},
    };

    vi.resetModules();
    // The real app's head bootstrap sets this before first paint; preset it
    // so the computed scheme is light from the first render.
    document.documentElement.setAttribute("data-mantine-color-scheme", "light");
    document.body.innerHTML = `
      <div id="xwing-editor-root"></div>
      <div id="auth-overlay" hidden><h2 id="auth-overlay-title"></h2><p id="auth-overlay-message"></p></div>
      <script id="xwing-editor-bootstrap" type="application/json">${JSON.stringify(editorBoot)}</script>
    `;
    await import("../../frontend/src/editor.tsx?theme-editor");

    await vi.waitFor(() => expect(MockEditorView.instances).toHaveLength(1), { timeout: 3000 });
    expect(compartment.ofCalls.length).toBeGreaterThanOrEqual(1);
    // Mantine's computed scheme starts at its "dark" default and settles to
    // the light OS preference a tick after mount; wait for the header's
    // theme icon to reflect light, then forget any mount-time reconfigure
    // so the assertions below only see calls caused by the toggles.
    await vi.waitFor(
      () => expect(document.querySelector('[aria-label="Color theme"] .tabler-icon-sun')).not.toBeNull(),
      { timeout: 3000 },
    );
    compartment.reconfigureCalls.length = 0;
    MockEditorView.instances[0]!.dispatches.length = 0;

    await openThemeMenu(document.body);
    await click(findByText(document.body, '[role="menuitem"]', "Dark")!);
    await vi.waitFor(() => expect(schemeAttribute()).toBe("dark"), { timeout: 3000 });
    await vi.waitFor(() => expect(compartment.reconfigureCalls).toContain(ONE_DARK), { timeout: 3000 });

    const view = MockEditorView.instances[0]!;
    expect(view.dispatches.length).toBeGreaterThanOrEqual(1);
    expect(view.dispatches.some((spec) => spec.effects?.ext === ONE_DARK)).toBe(true);
    // Live reconfiguration: the same editor instance, never remounted.
    expect(MockEditorView.instances).toHaveLength(1);

    await openThemeMenu(document.body);
    await click(findByText(document.body, '[role="menuitem"]', "Light")!);
    await vi.waitFor(() => expect(schemeAttribute()).toBe("light"), { timeout: 3000 });
    await vi.waitFor(
      () => {
        const last = compartment.reconfigureCalls[compartment.reconfigureCalls.length - 1];
        expect(Array.isArray(last)).toBe(true);
        expect((last as unknown[]).length).toBe(0);
      },
      { timeout: 3000 },
    );
    expect(MockEditorView.instances).toHaveLength(1);
  });
});
