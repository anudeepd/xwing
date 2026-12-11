import { act, createElement } from "../../frontend/node_modules/react";
import { createRoot } from "../../frontend/node_modules/react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { AuthOverlay } from "../../frontend/src/auth-overlay";
import { formatBytes, formatDate, prefersReducedMotion } from "../../frontend/src/format";
import { nearestSurvivor, selectionRange } from "../../frontend/src/selection";
import {
  beginAuthRedirect,
  consumeHandover,
  createAuthSession,
  currentAuthRedirectTarget,
  dismissBootCard,
  isLoginResponseUrl,
  loginUrlForCurrentPage,
  markHandover,
  noteAuthActivity,
  redirectToLoginNow,
  resetAuthActivityForTests,
  startAuthActivityHeartbeat,
  startAuthIdleTimer,
} from "../../frontend/src/shared.js";
import { nextSort, normalizeSortPreference, sortFiles } from "../../frontend/src/sort";
import { encodePath, parseBootstrap } from "../../frontend/src/types";
import type { XwingBootstrapV1, XwingFile } from "../../frontend/src/types";
import { renderVars } from "../../frontend/src/mantine-vars";
import { useScrollLock } from "../../frontend/src/use-scroll-lock";
import { Providers } from "../../frontend/src/providers";
import { FileIcon } from "../../frontend/src/features/files/FileIcon";
import { createAdminApi, type AuthFetch } from "../../frontend/src/features/admin/api";
import { authFetch, fetchDirectory } from "../../frontend/src/features/files/api";

(globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const bootstrap: XwingBootstrapV1 = {
  version: 1,
  path: "/",
  breadcrumbs: [{ name: "Home", path: "/" }],
  user: { name: "alice", authenticated: true },
  permissions: { read: true, write: true, delete: true },
  files: [],
  upload: { chunkSize: 1024, parallelDefault: 4 },
};

const file = (
  name: string,
  options: Partial<XwingFile> = {},
): XwingFile => ({
  name,
  path: `/${name}`,
  kind: "file",
  size: 1,
  modified: "2026-01-01",
  editable: true,
  ...options,
});

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  document.body.innerHTML = "";
});

describe("shared value formatting", () => {
  it("formats bytes across every unit boundary and keeps whole bytes integral", () => {
    expect(formatBytes(0)).toBe("0 B");
    expect(formatBytes(1023)).toBe("1023 B");
    expect(formatBytes(1024)).toBe("1.0 KB");
    expect(formatBytes(1024 ** 2)).toBe("1.0 MB");
    expect(formatBytes(1024 ** 3)).toBe("1.0 GB");
    expect(formatBytes(1024 ** 4)).toBe("1.0 TB");
    expect(formatBytes(1024 ** 5)).toBe("1024.0 TB");
  });

  it("formats a date", () => {
    expect(formatDate("2026-08-01T12:00:00Z")).toMatch(/2026/);
  });

  it("reads the reduced-motion preference from the media query", () => {
    window.matchMedia = vi.fn(() => ({ matches: true })) as unknown as typeof window.matchMedia;
    expect(prefersReducedMotion()).toBe(true);
    window.matchMedia = vi.fn(() => ({ matches: false })) as unknown as typeof window.matchMedia;
    expect(prefersReducedMotion()).toBe(false);
  });
});

describe("directory response parsing", () => {
  it("accepts a complete response", () => {
    expect(parseBootstrap(bootstrap)).toBe(bootstrap);
  });

  it("rejects every malformed top-level shape", () => {
    expect(() => parseBootstrap(null)).toThrow("Unsupported");
    expect(() => parseBootstrap([])).toThrow("Unsupported");
    expect(() => parseBootstrap({ ...bootstrap, version: 2 })).toThrow("Unsupported");
    expect(() => parseBootstrap({ ...bootstrap, path: 1 })).toThrow("Unsupported");
    expect(() => parseBootstrap({ ...bootstrap, breadcrumbs: null })).toThrow("Invalid X-wing directory response");
    expect(() => parseBootstrap({ ...bootstrap, files: null })).toThrow("Invalid X-wing directory response");
    expect(() => parseBootstrap({ ...bootstrap, user: null })).toThrow("Invalid X-wing directory response");
    expect(() => parseBootstrap({ ...bootstrap, permissions: null })).toThrow("Invalid X-wing directory response");
    expect(() => parseBootstrap({ ...bootstrap, upload: null })).toThrow("Invalid X-wing directory response");
  });

  it("rejects malformed file entries", () => {
    expect(() => parseBootstrap({ ...bootstrap, files: [null] })).toThrow("Invalid file entry");
    expect(() => parseBootstrap({ ...bootstrap, files: [{ ...file("a"), name: 1 }] })).toThrow("Invalid file entry");
    expect(() => parseBootstrap({ ...bootstrap, files: [{ ...file("a"), path: 1 }] })).toThrow("Invalid file entry");
    expect(() => parseBootstrap({ ...bootstrap, files: [{ ...file("a"), kind: "link" }] })).toThrow("Invalid file entry");
    expect(() => parseBootstrap({ ...bootstrap, files: [{ ...file("a"), editable: "yes" }] })).toThrow("Invalid file entry");
  });

  it("encodes path segments while preserving a directory slash", () => {
    expect(encodePath("/")).toBe("/");
    expect(encodePath("")).toBe("/");
    expect(encodePath("/a b/")).toBe("/a%20b/");
    expect(encodePath("/a%20b/%23")).toBe("/a%20b/%23");
    expect(encodePath("a/b")).toBe("/a/b");
  });
});

describe("sort and selection edges", () => {
  it("normalizes mixed legacy, invalid and empty preferences", () => {
    expect(normalizeSortPreference("name")).toEqual([{ key: "modified", direction: "desc" }]);
    expect(normalizeSortPreference([null, 1, { key: "name" }, { key: "name", direction: "up" }])).toEqual([
      { key: "modified", direction: "desc" },
    ]);
    expect(normalizeSortPreference({ key: "mtime", dir: "asc" })).toEqual([
      { key: "modified", direction: "asc" },
    ]);
  });

  it("keeps at least one sort and removes a descending column", () => {
    expect(nextSort([], "name")).toEqual([{ key: "name", direction: "asc" }]);
    expect(nextSort([{ key: "name", direction: "desc" }], "name")).toEqual([
      { key: "name", direction: "asc" },
    ]);
    expect(nextSort([{ key: "modified", direction: "desc" }], "size")).toEqual([
      { key: "modified", direction: "desc" },
      { key: "size", direction: "asc" },
    ]);
  });

  it("sorts directories first, then every supported key in both directions", () => {
    const directory = file("dir", { kind: "directory", size: null, modified: null });
    const small = file("small", { size: 1, modified: "2026-01-01" });
    const large = file("large", { size: 2, modified: "2026-02-01" });
    expect(sortFiles([large, small, directory], [{ key: "name", direction: "asc" }]).map(item => item.name)).toEqual([
      "dir",
      "large",
      "small",
    ]);
    expect(sortFiles([large, small], [{ key: "size", direction: "desc" }]).map(item => item.name)).toEqual([
      "large",
      "small",
    ]);
    expect(sortFiles([large, small], [{ key: "modified", direction: "asc" }]).map(item => item.name)).toEqual([
      "small",
      "large",
    ]);
    expect(sortFiles([large, small], [{ key: "size", direction: "asc" }]).map(item => item.name)).toEqual([
      "small",
      "large",
    ]);
    expect(sortFiles(
      [file("same", { size: null }), file("other", { size: null })],
      [{ key: "size", direction: "desc" }],
    ).map(item => item.name)).toEqual(["other", "same"]);
  });

  it("returns the target or nothing when a range has no anchor", () => {
    const files = [{ path: "/a" }, { path: "/b" }];
    expect(selectionRange(files, null, 1)).toEqual(["/b"]);
    expect(selectionRange(files, null, 9)).toEqual([]);
    expect(selectionRange(files, "/a", 9)).toEqual(["/a", "/b"]);
    expect(nearestSurvivor(files, [])).toBeNull();
    expect(nearestSurvivor(files, ["/a", "/b"])).toBeNull();
  });
});

describe("shared session and handover helpers", () => {
  afterEach(() => {
    vi.useRealTimers();
  });

  it("throttles auth activity and keeps heartbeat activity current", () => {
    vi.useFakeTimers();
    vi.setSystemTime(0);
    resetAuthActivityForTests();
    const dispatch = vi.spyOn(window, "dispatchEvent");
    noteAuthActivity(window);
    noteAuthActivity(window);
    expect(dispatch).toHaveBeenCalledTimes(1);

    vi.setSystemTime(1001);
    const stop = startAuthActivityHeartbeat(window, 1000);
    expect(dispatch).toHaveBeenCalledTimes(2);
    vi.advanceTimersByTime(1000);
    expect(dispatch).toHaveBeenCalledTimes(3);
    stop();
  });

  it("does not install an idle timer when the timeout is disabled", () => {
    const add = vi.spyOn(window, "addEventListener");
    const cleanup = startAuthIdleTimer({ idleTimeoutSeconds: 0, onExpire: vi.fn() });
    cleanup();
    expect(add).not.toHaveBeenCalled();
  });

  it("expires once, ignores later input and can be cleaned up", () => {
    vi.useFakeTimers();
    const onExpire = vi.fn();
    const cleanup = startAuthIdleTimer({
      idleTimeoutSeconds: 1,
      idleGraceMs: 10,
      onExpire,
      activityEvents: ["keydown"],
    });
    vi.advanceTimersByTime(1010);
    expect(onExpire).toHaveBeenCalledOnce();
    window.dispatchEvent(new KeyboardEvent("keydown"));
    window.dispatchEvent(new Event("focus"));
    document.dispatchEvent(new Event("visibilitychange"));
    expect(onExpire).toHaveBeenCalledOnce();
    cleanup();
  });

  it("extends the deadline on activity and detects an overdue page wake", () => {
    vi.useFakeTimers();
    const onExpire = vi.fn();
    startAuthIdleTimer({
      idleTimeoutSeconds: 1,
      idleGraceMs: 0,
      onExpire,
      activityEvents: ["keydown"],
    });
    vi.advanceTimersByTime(900);
    window.dispatchEvent(new KeyboardEvent("keydown"));
    vi.advanceTimersByTime(900);
    expect(onExpire).not.toHaveBeenCalled();
    vi.advanceTimersByTime(100);
    window.dispatchEvent(new Event("pageshow"));
    expect(onExpire).toHaveBeenCalledOnce();
  });

  it("expires on the first event that arrives after the deadline", () => {
    vi.useFakeTimers();
    const onExpire = vi.fn();
    startAuthIdleTimer({
      idleTimeoutSeconds: 1,
      idleGraceMs: 0,
      onExpire,
      activityEvents: ["keydown"],
    });
    vi.setSystemTime(Date.now() + 5000);
    window.dispatchEvent(new KeyboardEvent("keydown"));
    expect(onExpire).toHaveBeenCalledOnce();
  });

  it("dismisses a missing or immediate boot card", () => {
    dismissBootCard(document, window);
    document.body.innerHTML = `<div role="region" aria-label="Loading"><div class="boot-loading">One</div></div>`;
    dismissBootCard(document, window, true);
    expect(document.querySelector('[role="region"]')).toBeNull();

    document.body.innerHTML = `<div class="boot-loading">Two</div>`;
    dismissBootCard(document, window, true);
    expect(document.querySelector(".boot-loading")).toBeNull();
  });

  it("lets a normal boot card fade before removing its region or itself", () => {
    vi.useFakeTimers();
    document.body.innerHTML = `<div role="region" aria-label="Loading"><div class="boot-loading">One</div></div>`;
    dismissBootCard(document, window);
    expect(document.querySelector(".boot-loading")?.classList.contains("out")).toBe(true);
    vi.advanceTimersByTime(240);
    expect(document.querySelector('[role="region"]')).toBeNull();

    document.body.innerHTML = `<div class="boot-loading">Two</div>`;
    dismissBootCard(document, window);
    vi.advanceTimersByTime(240);
    expect(document.querySelector(".boot-loading")).toBeNull();
  });

  it("survives denied session storage and builds login targets", () => {
    const denied = {
      sessionStorage: {
        setItem: () => { throw new Error("denied"); },
        getItem: () => { throw new Error("denied"); },
      },
    };
    expect(() => markHandover(denied as unknown as Window)).not.toThrow();
    expect(consumeHandover(denied as unknown as Window)).toBe(false);
    expect(currentAuthRedirectTarget({ pathname: "", search: "?q", hash: "#x" } as Location)).toBe("/?q#x");
    expect(loginUrlForCurrentPage({ pathname: "/a b", search: "?q=1", hash: "#x" } as Location)).toBe(
      "/_auth/login?redirect=%2Fa%20b%3Fq%3D1%23x",
    );
    expect(isLoginResponseUrl("")).toBe(false);
    expect(isLoginResponseUrl("http://[")).toBe(false);
    expect(isLoginResponseUrl("https://xwing.test/_auth/login?x=1")).toBe(true);

    const assign = vi.fn();
    redirectToLoginNow({
      location: { pathname: "/private", search: "?q=1", hash: "", href: "", assign },
    } as unknown as Window);
    expect(assign).toHaveBeenCalledWith("/_auth/login?redirect=%2Fprivate%3Fq%3D1");
  });

  it("shows the DOM overlay for an auth challenge and only redirects once", async () => {
    vi.useFakeTimers();
    document.body.innerHTML = `
      <div id="auth-overlay" hidden>
        <h2 id="auth-overlay-title"></h2>
        <p id="auth-overlay-message"></p>
        <button id="auth-overlay-action"></button>
      </div>
    `;
    const assign = vi.fn();
    const windowRef = {
      location: { pathname: "/private", search: "", hash: "", href: "", assign },
      setTimeout: vi.fn((callback: () => void) => { callback(); return 1; }),
      clearTimeout: vi.fn(),
      addEventListener: vi.fn(),
      removeEventListener: vi.fn(),
      dispatchEvent: vi.fn(),
    };
    const session = createAuthSession({
      windowRef: windowRef as unknown as Window,
      fetchRef: vi.fn(async () => ({ status: 401, url: "" })) as unknown as typeof fetch,
    });
    await expect(session.authFetch("/private")).rejects.toThrow("authentication required");
    expect(document.getElementById("auth-overlay")?.hidden).toBe(false);
    expect(document.getElementById("auth-overlay-title")?.textContent).toBe("Session expired");
    expect(assign).toHaveBeenCalledTimes(1);
    document.getElementById("auth-overlay-action")!.click();
    expect(assign).toHaveBeenCalledTimes(2);
    session.redirectToLogin();
    expect(assign).toHaveBeenCalledTimes(2);
    expect(session.isRedirecting()).toBe(true);
  });

  it("wires logout once and exposes a no-op overlay path", () => {
    document.body.innerHTML = `
      <form id="logout-form"></form>
      <div id="auth-overlay" hidden><button id="auth-overlay-action"></button></div>
    `;
    const form = document.getElementById("logout-form") as HTMLFormElement;
    const submit = vi.fn();
    form.submit = submit;
    const windowRef = {
      location: { pathname: "/", search: "", hash: "", href: "", assign: vi.fn() },
      setTimeout: vi.fn((callback: () => void) => { callback(); return 1; }),
      clearTimeout: vi.fn(),
      addEventListener: vi.fn(),
      removeEventListener: vi.fn(),
      dispatchEvent: vi.fn(),
    };
    const session = createAuthSession({ windowRef: windowRef as unknown as Window });
    session.wireLogoutForm();
    form.dispatchEvent(new Event("submit", { cancelable: true }));
    form.dispatchEvent(new Event("submit", { cancelable: true }));
    expect(submit).toHaveBeenCalledOnce();
    expect(document.getElementById("auth-overlay")?.hidden).toBe(false);
    expect(document.getElementById("auth-overlay-action")?.hidden).toBe(true);
    session.showAuthOverlay({ title: "Again", message: "Still here", action: "Sign in" });
    session.showAuthOverlay({ title: "Again", message: "Still here", action: "Sign in" });
    expect(document.getElementById("auth-overlay-action")?.hidden).toBe(false);

    document.body.innerHTML = "";
    const empty = createAuthSession({ windowRef: windowRef as unknown as Window });
    expect(() => empty.wireLogoutForm()).not.toThrow();
    empty.showAuthOverlay({ title: "x", message: "y", action: "" });
    expect(empty.isRedirecting()).toBe(false);
  });

  it("dispatches the React redirect event once", () => {
    vi.useFakeTimers();
    const dispatch = vi.spyOn(window, "dispatchEvent");
    beginAuthRedirect(1);
    beginAuthRedirect(1);
    expect(dispatch.mock.calls.filter(([event]) => event.type === "xwing:auth-redirect")).toHaveLength(1);
  });
});

describe("auth overlay", () => {
  beforeEach(() => {
    window.matchMedia = vi.fn(() => ({ matches: false })) as unknown as typeof window.matchMedia;
  });

  it("renders the expired action and the logout message without an action", async () => {
    const container = document.createElement("div");
    document.body.append(container);
    const root = createRoot(container);
    await act(async () => root.render(createElement(AuthOverlay, { kind: "expired" })));
    expect(container.textContent).toContain("Session expired");
    expect(container.querySelector("button")?.textContent).toBe("Sign in now");

    await act(async () => root.render(createElement(AuthOverlay, { kind: "logout" })));
    expect(container.textContent).toContain("Signing out");
    expect(container.querySelector("button")).toBeNull();
    await act(async () => root.unmount());
  });
});

describe("mantine build-time variables", () => {
  it("renders the merged xwing scale for both colour schemes", () => {
    const css = renderVars();
    expect(css).toContain('[data-mantine-color-scheme="dark"]');
    expect(css).toContain('[data-mantine-color-scheme="light"]');
    expect(css).toContain("--mantine-color-xwing-6:");
    expect(css.endsWith("\n")).toBe(true);
  });
});

describe("scroll lock without a scrollbar", () => {
  it("locks overflow without padding compensation when no scrollbar shows", async () => {
    function Locked() {
      useScrollLock(true);
      return createElement("div", null, "locked");
    }
    Object.defineProperty(document.documentElement, "clientWidth", {
      configurable: true,
      get: () => window.innerWidth,
    });
    try {
      const container = document.createElement("div");
      document.body.append(container);
      const root = createRoot(container);
      await act(async () => root.render(createElement(Locked)));
      expect(document.documentElement.style.overflow).toBe("hidden");
      expect(document.documentElement.style.paddingRight).toBe("");
      await act(async () => root.unmount());
      expect(document.documentElement.style.overflow).toBe("");
    } finally {
      delete (document.documentElement as unknown as { clientWidth?: number }).clientWidth;
      document.documentElement.style.overflow = "";
      document.documentElement.style.paddingRight = "";
    }
  });
});

describe("file icons", () => {
  it("picks the glyph and extents for every file kind", async () => {
    window.matchMedia = ((query: string) => ({
      matches: false,
      media: query,
      onchange: null,
      addListener: () => undefined,
      removeListener: () => undefined,
      addEventListener: () => undefined,
      removeEventListener: () => undefined,
      dispatchEvent: () => false,
    })) as unknown as typeof window.matchMedia;
    const container = document.createElement("div");
    document.body.append(container);
    const root = createRoot(container);
    const cases: Array<[XwingFile, string]> = [
      [file("docs", { kind: "directory", size: null }), "tabler-icon-folder-filled"],
      [file("paper.PDF"), "tabler-icon-file-type-pdf"],
      [file("bundle.zip"), "tabler-icon-file-zip"],
      [file("bundle.tar.gz"), "tabler-icon-archive"],
      [file("photo.png"), "tabler-icon-photo"],
      [file("song.mp3"), "tabler-icon-music"],
      [file("clip.mp4"), "tabler-icon-video"],
      [file("app.ts", { editable: false }), "tabler-icon-file-code"],
      [file("mystery.zzz", { editable: true }), "tabler-icon-file-code"],
      [file("notes.txt", { editable: false }), "tabler-icon-file-text"],
      [file("blob.bin", { editable: false }), "tabler-icon-file"],
      [file("LICENSE", { editable: false }), "tabler-icon-file"],
      [file(".hidden", { editable: false }), "tabler-icon-file"],
    ];
    for (const [candidate, iconClass] of cases) {
      await act(async () => root.render(
        createElement(Providers, null, createElement(FileIcon, { file: candidate })),
      ));
      expect(container.querySelector(`.${iconClass}`), candidate.name).not.toBeNull();
    }
    await act(async () => root.unmount());
  });
});

describe("admin api client without signals", () => {
  it("omits the signal when the caller has none and defaults an empty scope", async () => {
    const calls: Array<{ url: string; init?: RequestInit }> = [];
    const authFetchStub: AuthFetch = async (input, init) => {
      calls.push({ url: String(input), init });
      return { ok: true, status: 200, json: async () => ({ ok: true }) } as Response;
    };
    const api = createAdminApi(authFetchStub);

    await api.getMetrics();
    await api.getUsers();
    await api.getActivity({ username: "alice", since: "2026-01-01", scope: "" });
    await api.getTrash();

    expect(calls.map(call => call.url)).toEqual([
      "/api/admin/metrics",
      "/api/admin/users",
      expect.stringContaining("/api/admin/activity?"),
      "/api/admin/trash",
    ]);
    for (const call of calls) expect(call.init?.signal).toBeUndefined();
    const params = new URLSearchParams(calls[2]!.url.split("?")[1]);
    expect(params.get("scope")).toBe("file");
    expect(params.get("username")).toBe("alice");
    expect(params.get("since")).toBe("2026-01-01T00:00:00+00:00");
    expect(calls[3]?.init?.cache).toBe("no-store");

    const controller = new AbortController();
    await api.getTrash(controller.signal);
    expect(calls[calls.length - 1]?.init?.signal).toBe(controller.signal);
  });
});

describe("file api fetches", () => {
  it("treats a malformed response URL as a plain response, not a login", async () => {
    vi.stubGlobal("fetch", vi.fn(async () => ({
      status: 200,
      ok: true,
      url: "http://[",
      headers: new Headers(),
    })));
    const response = await authFetch("/alpha.txt");
    expect(response.status).toBe(200);
  });

  it("reads a directory without a caller signal", async () => {
    const fetchMock = vi.fn(async (_input: RequestInfo | URL, init?: RequestInit) => ({
      ok: true,
      status: 200,
      url: "http://xwing.test/",
      headers: new Headers({ "content-type": "application/vnd.xwing.directory+json" }),
      json: async () => bootstrap,
      signal: init?.signal,
    }));
    vi.stubGlobal("fetch", fetchMock);
    await expect(fetchDirectory("/")).resolves.toBe(bootstrap);
    expect(fetchMock.mock.calls[0]?.[1]?.signal).toBeUndefined();
  });
});
