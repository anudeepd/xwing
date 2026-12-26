import {
  act,
  createElement,
  type ReactElement,
  type ReactNode,
} from "../../frontend/node_modules/react";
import { createRoot, type Root } from "../../frontend/node_modules/react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi, type Mock } from "vitest";

import { notifications } from "../../frontend/node_modules/@mantine/notifications/esm/index.mjs";
import { AppProviders } from "../../frontend/src/providers";
import {
  Failure,
  authFetch,
  contentDispositionFilename,
  downloadBlob,
  errorFailure,
  errorMessage,
  fetchDirectory,
  responseFailure,
  type PermissionDetails,
} from "../../frontend/src/screens/browser/api";
import {
  ErrorDetails,
  addFailureToast,
  addToast,
} from "../../frontend/src/screens/browser/feedback";
import { FileGrid } from "../../frontend/src/screens/browser/file-grid";
import {
  FileGlyph,
  fileFormatLabel,
  isImageFile,
} from "../../frontend/src/screens/browser/file-visual";
import { BrowserHeader, BrowserMobileFilters } from "../../frontend/src/screens/browser/header";
import {
  InspectorActions,
  InspectorPane,
  InspectorSummary,
} from "../../frontend/src/screens/browser/inspector";
import {
  UploadBar,
  UploadControl,
  UploadsDrawer,
} from "../../frontend/src/screens/browser/uploads";
import { readSort, writeSort } from "../../frontend/src/screens/browser/sort-preference";
import { readView, writeView } from "../../frontend/src/screens/browser/view";
import type { SortEntry } from "../../frontend/src/sort";
import {
  DIRECTORY_MEDIA_TYPE,
  type XwingBootstrapV1,
  type XwingFile,
} from "../../frontend/src/types";
import type { UploadItem, UploadSnapshot } from "../../frontend/src/upload-manager";

(globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT =
  true;

const technicalDetails: PermissionDetails = {
  operation: "delete",
  requirement: "write",
  reason: "Missing write permission",
  process: { user: "alice", group: "staff" },
  nodes: [
    {
      role: "folder",
      path: "/",
      requires: [],
      exists: true,
      kind: "directory",
      owner: "root",
      group: "wheel",
      mode: "0755",
      symbolic: "drwxr-xr-x",
      access: { read: true, write: true, execute: true },
    },
    {
      role: "file",
      path: "/locked/secret.txt",
      requires: ["read", "write"],
      exists: true,
      kind: "file",
      owner: "root",
      group: "wheel",
      mode: "0600",
      symbolic: "-rw-------",
      access: { read: false, write: false, execute: false },
    },
    {
      role: "folder",
      path: "/missing",
      requires: [],
      exists: false,
    },
  ],
};

const bootstrap: XwingBootstrapV1 = {
  version: 1,
  path: "/",
  breadcrumbs: [{ name: "Home", path: "/" }],
  user: { name: "alice", authenticated: true },
  permissions: { read: true, write: true, delete: true },
  files: [],
  upload: { chunkSize: 1024, parallelDefault: 4 },
};

const upload = (overrides: Partial<UploadItem> = {}): UploadItem => ({
  id: "u1",
  name: "report.txt",
  relativePath: "report.txt",
  destination: "/",
  size: 1024,
  uploaded: 0,
  speed: 0,
  status: "uploading",
  ...overrides,
});

const snapshot = (...items: UploadItem[]): UploadSnapshot => ({
  items,
  active: items.length,
  parallel: 4,
});

function mediaStub(matches: (query: string) => boolean = () => false): typeof window.matchMedia {
  return vi.fn((query: string) => ({
    get matches() {
      return matches(query);
    },
    media: query,
    onchange: null,
    addEventListener() {},
    removeEventListener() {},
    addListener() {},
    removeListener() {},
    dispatchEvent() {
      return false;
    },
  })) as unknown as typeof window.matchMedia;
}

function makeStorage(overrides: Partial<Storage> = {}): Storage {
  const data = new Map<string, string>();
  return {
    getItem: overrides.getItem ?? ((key) => data.get(String(key)) ?? null),
    setItem:
      overrides.setItem ??
      ((key, value) => {
        data.set(String(key), String(value));
      }),
    removeItem:
      overrides.removeItem ??
      ((key) => {
        data.delete(String(key));
      }),
    clear:
      overrides.clear ??
      (() => {
        data.clear();
      }),
    key: overrides.key ?? ((index) => [...data.keys()][index] ?? null),
    get length() {
      return overrides.length ?? data.size;
    },
  };
}

function installStorage(overrides: Partial<Storage> = {}): Storage {
  const storage = makeStorage(overrides);
  vi.stubGlobal("localStorage", storage);
  Object.defineProperty(window, "localStorage", { configurable: true, value: storage });
  return storage;
}

let container: HTMLDivElement;
let root: Root;
let clipboardWrite: Mock;

beforeEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.useRealTimers();
  document.body.innerHTML = "";
  document.head.innerHTML = "";
  window.matchMedia = mediaStub();
  installStorage();
  globalThis.ResizeObserver = class {
    observe() {}
    unobserve() {}
    disconnect() {}
  } as unknown as typeof ResizeObserver;
  globalThis.IntersectionObserver = class {
    observe() {}
    unobserve() {}
    disconnect() {}
  } as unknown as typeof IntersectionObserver;
  window.scrollTo = vi.fn();
  Element.prototype.scrollIntoView = vi.fn();
  document.execCommand = vi.fn(() => true);
  clipboardWrite = vi.fn(async () => {});
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: { writeText: clipboardWrite },
  });
  container = document.createElement("div");
  document.body.append(container);
  root = createRoot(container);
});

afterEach(async () => {
  const { resetAuthRedirectForTests } = await import("../../frontend/src/shared.js");
  resetAuthRedirectForTests();
  await act(async () => {
    root.unmount();
  });
  container.remove();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.useRealTimers();
  document.body.innerHTML = "";
  document.head.innerHTML = "";
});

async function render(element: ReactNode): Promise<void> {
  await act(async () => {
    root.render(createElement(AppProviders, null, element));
  });
}

async function clickElement(element: Element | null | undefined): Promise<void> {
  if (!element) throw new Error("missing element to click");
  await act(async () => {
    (element as HTMLElement).click();
  });
}

async function dispatch(target: EventTarget, event: Event): Promise<Event> {
  await act(async () => {
    target.dispatchEvent(event);
  });
  return event;
}

async function setInputValue(input: HTMLInputElement, value: string): Promise<void> {
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, value);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

function allButtons(scope: ParentNode = container): HTMLButtonElement[] {
  return [...scope.querySelectorAll("button")];
}

function buttonByText(text: string, scope: ParentNode = container): HTMLButtonElement | undefined {
  return allButtons(scope).find(
    (button) => button.textContent?.replace(/\s+/g, " ").trim() === text,
  );
}

function buttonByLabel(
  label: string,
  scope: ParentNode = container,
): HTMLButtonElement | undefined {
  return allButtons(scope).find((button) => button.getAttribute("aria-label") === label);
}

function anchorByText(text: string, scope: ParentNode = container): HTMLAnchorElement | undefined {
  return [...scope.querySelectorAll("a")].find(
    (anchor) => anchor.textContent?.replace(/\s+/g, " ").trim() === text,
  );
}

describe("view and sort preferences", () => {
  it("persists the view mode and degrades when storage is unavailable", () => {
    expect(readView()).toBe("list");
    writeView("grid");
    expect(readView()).toBe("grid");
    expect(localStorage.getItem("xwing.view")).toBe("grid");
    writeView("list");
    expect(readView()).toBe("list");

    installStorage({
      getItem: () => {
        throw new Error("storage blocked");
      },
    });
    expect(readView()).toBe("list");

    installStorage({
      setItem: () => {
        throw new Error("storage blocked");
      },
    });
    expect(() => writeView("grid")).not.toThrow();
  });

  it("persists multi-key sort per user and falls back on malformed or unavailable storage", () => {
    const entries: SortEntry[] = [
      { key: "name", direction: "asc" },
      { key: "size", direction: "desc" },
    ];
    expect(readSort("alice")).toEqual([{ key: "modified", direction: "desc" }]);
    writeSort("alice", entries);
    expect(readSort("alice")).toEqual(entries);
    expect(localStorage.getItem("xwing.sort.v2.bob")).toBeNull();

    installStorage({
      getItem: () => "{not-json",
    });
    expect(readSort("alice")).toEqual([{ key: "modified", direction: "desc" }]);

    installStorage({
      getItem: () => JSON.stringify([{ key: "name", direction: "asc" }]),
    });
    expect(readSort("alice")).toEqual([{ key: "name", direction: "asc" }]);

    installStorage({
      setItem: () => {
        throw new Error("storage blocked");
      },
    });
    expect(() => writeSort("alice", entries)).not.toThrow();
  });
});

describe("browser API helpers", () => {
  it("marks requests with error details and redirects on authentication responses", async () => {
    const fetchMock = vi
      .fn()
      .mockResolvedValueOnce({ status: 200, url: "" })
      .mockResolvedValueOnce({ status: 401, url: "http://xwing.test/secret" })
      .mockResolvedValueOnce({ status: 200, url: "http://xwing.test/_auth/login" });
    vi.stubGlobal("fetch", fetchMock);
    vi.useFakeTimers();

    const plain = await authFetch("/api/files", { headers: { "X-Custom": "yes" } });
    expect(plain).toMatchObject({ status: 200 });
    const firstInit = fetchMock.mock.calls[0]![1] as RequestInit;
    const headers = firstInit.headers as Headers;
    expect(headers.get("X-Xwing-Error-Details")).toBe("1");
    expect(headers.get("X-Custom")).toBe("yes");

    await expect(authFetch("/api/secret")).rejects.toThrow("authentication required");
    await expect(authFetch("/api/login")).rejects.toThrow("authentication required");
    expect(fetchMock).toHaveBeenCalledTimes(3);
  });

  it("formats errors and extracts failure details", () => {
    const failure = new Failure("Denied", technicalDetails);
    expect(failure.name).toBe("Failure");
    expect(failure.message).toBe("Denied");
    expect(errorMessage(failure)).toBe("Denied");
    expect(errorMessage("not an error")).toBe("Something went wrong");
    expect(errorFailure(failure)).toEqual({ message: "Denied", technical: technicalDetails });
    expect(errorFailure(new Error("Network"))).toEqual({
      message: "Network",
      technical: undefined,
    });
    expect(errorFailure(42)).toEqual({
      message: "Something went wrong",
      technical: undefined,
    });
  });

  it("maps response statuses with JSON details and fallbacks", async () => {
    const makeResponse = (status: number, body?: unknown, failJson = false): Response =>
      ({
        status,
        json: failJson ? () => Promise.reject(new Error("no json")) : () => Promise.resolve(body),
      }) as unknown as Response;

    await expect(
      responseFailure(makeResponse(404, { technical: technicalDetails })),
    ).resolves.toEqual({
      message: "That file or folder no longer exists.",
      technical: technicalDetails,
    });
    await expect(responseFailure(makeResponse(500, { detail: "disk full" }))).resolves.toEqual({
      message: "disk full",
      technical: undefined,
    });
    await expect(responseFailure(makeResponse(500, { detail: "" }))).resolves.toEqual({
      message: "Request failed (500)",
      technical: undefined,
    });
    await expect(responseFailure(makeResponse(404, undefined, true))).resolves.toEqual({
      message: "That file or folder no longer exists.",
      technical: undefined,
    });
    await expect(responseFailure(makeResponse(500, undefined, true))).resolves.toEqual({
      message: "Request failed (500)",
      technical: undefined,
    });
  });

  it("fetches and validates directory media types", async () => {
    const requests: Array<{ input: RequestInfo | URL; init: RequestInit }> = [];
    const fetchMock = vi.fn(async (input: RequestInfo | URL, init: RequestInit = {}) => {
      requests.push({ input, init });
      return {
        ok: true,
        status: 200,
        url: "http://xwing.test/docs/",
        headers: new Headers({
          "content-type": `${DIRECTORY_MEDIA_TYPE}; charset=utf-8`,
        }),
        json: async () => bootstrap,
      } as unknown as Response;
    });
    vi.stubGlobal("fetch", fetchMock);
    const controller = new AbortController();

    await expect(fetchDirectory("/docs/", controller.signal)).resolves.toEqual(bootstrap);
    expect(String(requests[0]!.input)).toBe("/docs/");
    const headers = new Headers(requests[0]!.init.headers);
    expect(headers.get("Accept")).toBe(DIRECTORY_MEDIA_TYPE);
    expect(requests[0]!.init.signal).toBe(controller.signal);

    vi.stubGlobal(
      "fetch",
      vi.fn(async () => ({
        ok: true,
        status: 200,
        url: "http://xwing.test/plain/",
        headers: new Headers({ "content-type": "text/plain" }),
        json: async () => bootstrap,
      })),
    );
    await expect(fetchDirectory("/plain/", controller.signal)).rejects.toThrow(
      "The server returned an unexpected response",
    );

    vi.stubGlobal(
      "fetch",
      vi.fn(async () => ({
        ok: true,
        status: 200,
        url: "http://xwing.test/missing-header/",
        headers: new Headers(),
        json: async () => bootstrap,
      })),
    );
    await expect(fetchDirectory("/missing-header/", controller.signal)).rejects.toThrow(
      "The server returned an unexpected response",
    );

    vi.stubGlobal(
      "fetch",
      vi.fn(async () => ({
        ok: false,
        status: 404,
        url: "http://xwing.test/gone/",
        headers: new Headers({ "content-type": DIRECTORY_MEDIA_TYPE }),
        json: async () => ({ technical: technicalDetails }),
      })),
    );
    const failure = await fetchDirectory("/gone/", controller.signal).catch((error) => error);
    expect(failure).toBeInstanceOf(Failure);
    expect(failure.message).toBe("That file or folder no longer exists.");
    expect(failure.technical).toEqual(technicalDetails);

    vi.stubGlobal(
      "fetch",
      vi.fn(async () => ({
        ok: false,
        status: 500,
        url: "http://xwing.test/boom/",
        headers: new Headers({ "content-type": "text/plain" }),
        json: async () => ({}),
      })),
    );
    const unmapped = await fetchDirectory("/boom/", controller.signal).catch((error) => error);
    expect(unmapped).toBeInstanceOf(Failure);
    expect(unmapped.message).toBe("Request failed (500)");
    expect(unmapped.technical).toBeUndefined();
  });

  it("downloads blobs and parses content-disposition filenames", () => {
    const createObjectURL = vi.fn(() => "blob:x");
    const revokeObjectURL = vi.fn();
    Object.defineProperty(URL, "createObjectURL", { configurable: true, value: createObjectURL });
    Object.defineProperty(URL, "revokeObjectURL", { configurable: true, value: revokeObjectURL });
    let clicked: HTMLAnchorElement | undefined;
    vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(function (
      this: HTMLAnchorElement,
    ) {
      clicked = this;
    });
    vi.useFakeTimers();
    try {
      downloadBlob(new Blob(["hello"]), "hello.txt");
      expect(createObjectURL).toHaveBeenCalledTimes(1);
      expect(clicked?.download).toBe("hello.txt");
      expect(clicked?.href).toBe("blob:x");
      vi.advanceTimersByTime(1000);
      expect(revokeObjectURL).toHaveBeenCalledWith("blob:x");
    } finally {
      vi.useRealTimers();
      Reflect.deleteProperty(URL, "createObjectURL");
      Reflect.deleteProperty(URL, "revokeObjectURL");
    }

    expect(contentDispositionFilename('attachment; filename="report.pdf"')).toBe("report.pdf");
    expect(contentDispositionFilename("attachment; filename*=UTF-8''my%20file.txt")).toBe(
      "my file.txt",
    );
    expect(contentDispositionFilename("inline")).toBeNull();
    expect(contentDispositionFilename(null)).toBeNull();
  });
});

describe("feedback toasts and error details", () => {
  it("renders permission details only when present", async () => {
    await render(createElement(ErrorDetails, { details: undefined }));
    expect(container.querySelector("details")).toBeNull();

    await render(createElement(ErrorDetails, { details: technicalDetails }));
    const details = container.querySelector("details")!;
    expect(details).not.toBeNull();
    expect(details.textContent).toContain("Technical details");
    expect(details.textContent).toContain("Operation");
    expect(details.textContent).toContain("delete");
    expect(details.textContent).toContain("Requirement");
    expect(details.textContent).toContain("write");
    expect(details.textContent).toContain("Why");
    expect(details.textContent).toContain("Missing write permission");
    expect(details.textContent).toContain("alice · staff");
    expect(details.textContent).toContain("folder · /");
    expect(details.textContent).toContain("Owner");
    expect(details.textContent).toContain("root");
    expect(details.textContent).toContain("Group");
    expect(details.textContent).toContain("wheel");
    expect(details.textContent).toContain("Mode");
    expect(details.textContent).toContain("0755 drwxr-xr-x");
    expect(details.textContent).toContain("Requires");
    expect(details.textContent).toContain("none");
    expect(details.textContent).toContain("read + write");
    expect(details.textContent).toContain("read yes · write yes · execute yes");
    expect(details.textContent).toContain("read no · write no · execute no");
    expect(details.textContent).toContain("Missing");
    expect(details.textContent).toContain("file · /locked/secret.txt");
  });

  it("shows success and failure notices, runs actions and varies technical duration", async () => {
    const show = vi.spyOn(notifications, "show").mockReturnValue("toast-1");
    const hide = vi.spyOn(notifications, "hide").mockImplementation(() => {});
    const run = vi.fn();

    await act(async () => {
      addToast("Saved", "success", { label: "Undo", run }, 3000, technicalDetails);
    });
    expect(show).toHaveBeenCalledTimes(1);
    let options = show.mock.calls[0]![0] as {
      message: ReactElement;
      color: string;
      autoClose: number;
      withCloseButton: boolean;
    };
    expect(options.color).toBe("teal");
    expect(options.autoClose).toBe(3000);
    expect(options.withCloseButton).toBe(true);

    await render(options.message);
    expect(container.textContent).toContain("Saved");
    expect(container.textContent).toContain("Technical details");
    await clickElement(buttonByText("Undo", container));
    expect(hide).toHaveBeenCalledWith("toast-1");
    expect(run).toHaveBeenCalledTimes(1);

    show.mockClear();
    await act(async () => {
      addFailureToast({ message: "Permission denied", technical: technicalDetails });
    });
    options = show.mock.calls[0]![0] as typeof options;
    expect(options.color).toBe("red");
    expect(options.autoClose).toBe(15000);
    await render(options.message);
    expect(container.textContent).toContain("Permission denied");
    expect(container.textContent).toContain("Technical details");

    show.mockClear();
    await act(async () => {
      addFailureToast({ message: "Server offline", technical: undefined });
    });
    options = show.mock.calls[0]![0] as typeof options;
    expect(options.color).toBe("red");
    expect(options.autoClose).toBe(5200);
    await render(options.message);
    expect(container.textContent).toContain("Server offline");
    expect(container.textContent).not.toContain("Technical details");

    show.mockClear();
    await act(async () => {
      addToast("Moved to trash", "deleted");
    });
    options = show.mock.calls[0]![0] as typeof options;
    expect(options.color).toBe("teal");
    expect(options.autoClose).toBe(5200);
    expect(options.message).toBeTruthy();
  });
});

describe("file visuals", () => {
  const glyphFile = (name: string, overrides: Partial<XwingFile> = {}): XwingFile => ({
    name,
    path: `/${name}`,
    kind: "file",
    size: 0,
    modified: null,
    editable: false,
    ...overrides,
  });

  it("labels file formats and detects image files", () => {
    expect(fileFormatLabel({ kind: "directory", name: "docs", editable: false })).toBe("Folder");
    expect(fileFormatLabel(glyphFile("report.pdf"))).toBe("PDF");
    expect(fileFormatLabel(glyphFile("photo.JPG"))).toBe("Image");
    expect(fileFormatLabel(glyphFile("clip.mp4"))).toBe("Video");
    expect(fileFormatLabel(glyphFile("song.mp3"))).toBe("Audio");
    expect(fileFormatLabel(glyphFile("bundle.zip"))).toBe("Archive");
    expect(fileFormatLabel(glyphFile("config.yaml"))).toBe("YAML");
    expect(fileFormatLabel(glyphFile("readme.md"))).toBe("Markdown");
    expect(fileFormatLabel(glyphFile("notes.txt"))).toBe("Text");
    expect(fileFormatLabel(glyphFile("script.unknown", { editable: true }))).toBe("Text");
    expect(fileFormatLabel(glyphFile("script.unknown"))).toBe("UNKNOWN");
    expect(fileFormatLabel(glyphFile("Makefile"))).toBe("File");
    expect(fileFormatLabel(glyphFile("trailing."))).toBe("File");
    expect(fileFormatLabel(glyphFile("trailing.", { editable: true }))).toBe("Text");
    expect(fileFormatLabel(glyphFile("dotless", { editable: true }))).toBe("Text");

    expect(isImageFile(glyphFile("photo.png"))).toBe(true);
    expect(isImageFile(glyphFile("photo.png", { kind: "directory" }))).toBe(false);
    expect(isImageFile(glyphFile("notes.txt"))).toBe(false);
  });

  it("renders the matching glyph for each file type", async () => {
    const cases: Array<[XwingFile, string]> = [
      [glyphFile("docs", { kind: "directory" }), "tabler-icon-folder"],
      [glyphFile("photo.png"), "tabler-icon-photo"],
      [glyphFile("report.pdf"), "tabler-icon-file-type-pdf"],
      [glyphFile("archive.zip"), "tabler-icon-file-zip"],
      [glyphFile("clip.mp4"), "tabler-icon-movie"],
      [glyphFile("song.mp3"), "tabler-icon-file-music"],
      [glyphFile("notes.txt", { editable: true }), "tabler-icon-file-text"],
      [glyphFile("blob.bin"), "tabler-icon-file"],
    ];
    for (const [file, iconClass] of cases) {
      await render(createElement(FileGlyph, { file, size: 24, className: "extra" }));
      const wrapper = container.querySelector("span.xw-file-glyph")!;
      expect(wrapper.className).toBe("xw-file-glyph extra");
      expect(wrapper.getAttribute("aria-hidden")).toBe("true");
      const svg = wrapper.querySelector("svg")!;
      expect(svg.getAttribute("class")).toContain(iconClass);
      expect(svg.getAttribute("width")).toBe("24");
    }

    await render(createElement(FileGlyph, { file: glyphFile("notes.txt") }));
    const plain = container.querySelector("span.xw-file-glyph")!;
    expect(plain.className).toBe("xw-file-glyph");
    expect(plain.querySelector("svg")!.getAttribute("width")).toBe("18");
  });
});

describe("file grid", () => {
  const shortDate = (value: string): string =>
    new Intl.DateTimeFormat(undefined, { month: "short", day: "numeric" }).format(new Date(value));

  const gridFiles: XwingFile[] = [
    {
      name: "docs",
      path: "/docs/",
      kind: "directory",
      size: null,
      modified: "2026-08-01T10:00:00Z",
      editable: false,
    },
    {
      name: "empty",
      path: "/empty/",
      kind: "directory",
      size: null,
      modified: null,
      editable: false,
    },
    {
      name: "alpha.txt",
      path: "/alpha.txt",
      kind: "file",
      size: 2048,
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
  ];

  const gridProps = (overrides: Record<string, unknown> = {}) => ({
    files: gridFiles,
    rowSelection: { "/alpha.txt": true } as Record<string, boolean>,
    onSelect: vi.fn(),
    onToggleSelect: vi.fn(),
    onOpen: vi.fn(),
    onRename: vi.fn(),
    canRename: true,
    emptyState: createElement("p", { className: "custom-empty" }, "Nothing here"),
    ...overrides,
  });

  it("shows tiles for files and folders and renders the supplied empty state", async () => {
    await render(createElement(FileGrid, gridProps()));
    const grid = container.querySelector("[data-file-grid]")!;
    expect(grid).not.toBeNull();
    expect(grid.getAttribute("role")).toBe("group");
    expect(grid.getAttribute("aria-label")).toBe("Files");
    const tiles = [...container.querySelectorAll<HTMLButtonElement>(".xw-file-tile")];
    expect(tiles).toHaveLength(4);
    expect(tiles[0]!.getAttribute("aria-label")).toBe("docs folder");
    expect(tiles[2]!.getAttribute("aria-label")).toBe("alpha.txt file");
    expect(tiles[2]!.getAttribute("aria-pressed")).toBe("true");
    expect(tiles[0]!.getAttribute("aria-pressed")).toBe("false");
    expect(tiles[0]!.textContent).toContain("docs/");
    expect(tiles[0]!.textContent).toContain(`Folder · ${shortDate("2026-08-01T10:00:00Z")}`);
    expect(tiles[1]!.textContent).toContain("Folder · —");
    expect(tiles[2]!.textContent).toContain(`2.0 KB · ${shortDate("2026-08-01T11:00:00Z")}`);
    expect(tiles[3]!.textContent).toContain("— · —");

    await render(createElement(FileGrid, gridProps({ files: [] })));
    expect(container.querySelector("[data-file-grid]")).toBeNull();
    expect(container.querySelector(".custom-empty")?.textContent).toBe("Nothing here");
  });

  it("selects, opens, toggles and focuses tiles from pointer and keyboard input", async () => {
    const props = gridProps();
    await render(createElement(FileGrid, props));
    const tiles = (): HTMLButtonElement[] => [
      ...container.querySelectorAll<HTMLButtonElement>(".xw-file-tile"),
    ];

    await clickElement(tiles()[2]);
    expect(props.onSelect).toHaveBeenCalledTimes(1);
    expect(props.onSelect.mock.calls[0]![0]).toBe(gridFiles[2]);
    expect(props.onSelect.mock.calls[0]![1]).toBeTruthy();

    await dispatch(tiles()[0]!, new MouseEvent("dblclick", { bubbles: true, cancelable: true }));
    expect(props.onOpen).toHaveBeenCalledWith(gridFiles[0]);

    const normalDown = new MouseEvent("mousedown", {
      bubbles: true,
      cancelable: true,
      detail: 1,
    });
    await dispatch(tiles()[2]!, normalDown);
    expect(normalDown.defaultPrevented).toBe(false);
    const shiftDown = new MouseEvent("mousedown", {
      bubbles: true,
      cancelable: true,
      shiftKey: true,
      detail: 1,
    });
    await dispatch(tiles()[2]!, shiftDown);
    expect(shiftDown.defaultPrevented).toBe(true);
    const doubleDown = new MouseEvent("mousedown", {
      bubbles: true,
      cancelable: true,
      detail: 2,
    });
    await dispatch(tiles()[2]!, doubleDown);
    expect(doubleDown.defaultPrevented).toBe(true);

    const space = new KeyboardEvent("keydown", {
      key: " ",
      bubbles: true,
      cancelable: true,
    });
    await dispatch(tiles()[2]!, space);
    expect(space.defaultPrevented).toBe(true);
    expect(props.onToggleSelect).toHaveBeenCalledWith(gridFiles[2]);

    const enter = new KeyboardEvent("keydown", {
      key: "Enter",
      bubbles: true,
      cancelable: true,
    });
    await dispatch(tiles()[0]!, enter);
    expect(enter.defaultPrevented).toBe(true);
    expect(props.onOpen).toHaveBeenCalledWith(gridFiles[0]);

    props.onOpen.mockClear();
    const child = tiles()[2]!.querySelector(".xw-tile-glyph")!;
    await dispatch(
      child,
      new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }),
    );
    expect(props.onOpen).not.toHaveBeenCalled();

    const navigation: Array<[number, string, number]> = [
      [0, "ArrowRight", 1],
      [1, "ArrowDown", 2],
      [2, "ArrowLeft", 1],
      [1, "ArrowUp", 0],
      [0, "End", 3],
      [3, "Home", 0],
      [0, "ArrowLeft", 0],
      [3, "ArrowRight", 3],
      [0, "a", 0],
    ];
    for (const [start, key, expected] of navigation) {
      tiles()[start]!.focus();
      const event = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true });
      await dispatch(tiles()[start]!, event);
      expect(document.activeElement).toBe(tiles()[expected]);
    }

    tiles()[2]!.focus();
    tiles()[0]!.removeAttribute("data-grid-index");
    await dispatch(
      tiles()[0]!,
      new KeyboardEvent("keydown", { key: "ArrowRight", bubbles: true, cancelable: true }),
    );
    expect(document.activeElement).toBe(tiles()[1]);

    const grid = container.querySelector("[data-file-grid]")!;
    grid.removeAttribute("data-file-grid");
    tiles()[1]!.focus();
    await dispatch(
      tiles()[1]!,
      new KeyboardEvent("keydown", { key: "ArrowRight", bubbles: true, cancelable: true }),
    );
    expect(document.activeElement).toBe(tiles()[1]);

    const noToggleProps = gridProps({ onToggleSelect: undefined });
    await render(createElement(FileGrid, noToggleProps));
    const refreshed = [...container.querySelectorAll<HTMLButtonElement>(".xw-file-tile")];
    const noToggleSpace = new KeyboardEvent("keydown", {
      key: " ",
      bubbles: true,
      cancelable: true,
    });
    await dispatch(refreshed[2]!, noToggleSpace);
    expect(noToggleProps.onSelect).toHaveBeenCalledWith(gridFiles[2]);
    expect(noToggleProps.onToggleSelect).toBeUndefined();
  });
});

describe("browser header and mobile filters", () => {
  const crumbs = [
    { name: "Home", path: "/" },
    { name: "docs", path: "/docs/" },
    { name: "work", path: "/docs/work/" },
    { name: "leaf", path: "/docs/work/leaf/" },
  ];

  const headerProps = (overrides: Record<string, unknown> = {}) => ({
    breadcrumbs: crumbs,
    folderName: "leaf",
    query: "",
    onQueryChange: vi.fn(),
    searchRef: { current: null as HTMLInputElement | null },
    view: "list" as "list" | "grid",
    onViewChange: vi.fn(),
    onNewFolder: vi.fn(),
    onUploadFiles: vi.fn(),
    onUploadFolder: vi.fn(),
    canWrite: true,
    policyHint: "permission-notice",
    navOpen: false,
    onToggleNav: vi.fn(),
    onCrumbClick: vi.fn((event: { preventDefault: () => void }) => event.preventDefault()),
    ...overrides,
  });

  it("renders collapsed breadcrumbs and wires toolbar actions", async () => {
    const props = headerProps();
    await render(createElement(BrowserHeader, props as never));
    const topbar = container.querySelector(".xw-browser-topbar")!;
    const mobile = container.querySelector(".xw-mobile-topbar")!;
    expect(topbar).not.toBeNull();
    expect(mobile).not.toBeNull();
    expect(mobile.textContent).toContain("leaf");

    const trail = topbar.querySelector('[aria-label="Breadcrumb"]')!;
    expect(trail.querySelector(".xw-crumb-ellipsis")?.textContent).toBe("…");
    const links = [...trail.querySelectorAll<HTMLAnchorElement>("a.xw-crumb-link")];
    expect(links.map((link) => link.getAttribute("href"))).toEqual(["/", "/docs/work/"]);
    expect(links.map((link) => link.textContent)).toEqual(["Root", "work"]);
    expect(trail.querySelector(".xw-crumb-current")?.textContent).toBe("leaf");

    const input = topbar.querySelector<HTMLInputElement>('input[aria-label="Filter files"]')!;
    expect(props.searchRef.current).toBe(input);

    const navToggle = buttonByLabel("Toggle navigation", topbar)!;
    expect(navToggle.getAttribute("aria-expanded")).toBe("false");
    await clickElement(navToggle);
    expect(props.onToggleNav).toHaveBeenCalledTimes(1);

    await clickElement(buttonByText("New folder", topbar));
    expect(props.onNewFolder).toHaveBeenCalledTimes(1);

    await clickElement(buttonByText("Upload", topbar));
    expect(props.onUploadFiles).toHaveBeenCalledTimes(1);

    await clickElement(links[1]);
    expect(props.onCrumbClick).toHaveBeenCalledTimes(1);
    expect(props.onCrumbClick.mock.calls[0]![1]).toBe("/docs/work/");

    await clickElement(topbar.querySelector<HTMLInputElement>('input[type="radio"][value="grid"]'));
    expect(props.onViewChange).toHaveBeenCalledWith("grid");
    await render(createElement(BrowserHeader, { ...props, view: "grid" } as never));
    const refreshed = container.querySelector(".xw-browser-topbar")!;
    await clickElement(
      refreshed.querySelector<HTMLInputElement>('input[type="radio"][value="list"]'),
    );
    expect(props.onViewChange).toHaveBeenLastCalledWith("list");
  });

  it("renders every crumb when the trail is not collapsed", async () => {
    const props = headerProps({
      breadcrumbs: [
        { name: "Home", path: "/" },
        { name: "docs", path: "/docs/" },
        { name: "leaf", path: "/docs/leaf/" },
      ],
    });
    await render(createElement(BrowserHeader, props as never));
    const trail = container.querySelector('.xw-browser-topbar [aria-label="Breadcrumb"]')!;
    expect(trail.querySelector(".xw-crumb-ellipsis")).toBeNull();
    const links = [...trail.querySelectorAll<HTMLAnchorElement>("a.xw-crumb-link")];
    expect(links.map((link) => link.textContent)).toEqual(["Root", "docs"]);
    expect(trail.querySelector(".xw-crumb-current")?.textContent).toBe("leaf");
  });

  it("uses compact breadcrumbs on narrow layouts and handles search interactions", async () => {
    window.matchMedia = mediaStub((query) => query.includes("79.99em"));
    const props = headerProps({ query: "alp" });
    await render(createElement(BrowserHeader, props as never));
    const topbar = container.querySelector(".xw-browser-topbar")!;
    const trail = topbar.querySelector('[aria-label="Breadcrumb"]')!;
    expect(trail.querySelector(".xw-crumb-ellipsis")).toBeNull();
    const links = [...trail.querySelectorAll<HTMLAnchorElement>("a.xw-crumb-link")];
    expect(links.map((link) => link.textContent)).toEqual(["work"]);
    expect(trail.querySelector(".xw-crumb-current")?.textContent).toBe("leaf");

    const input = topbar.querySelector<HTMLInputElement>('input[aria-label="Filter files"]')!;
    expect(input.value).toBe("alp");
    const clear = buttonByLabel("Clear filter", topbar)!;
    expect(clear).toBeTruthy();
    input.focus();
    await clickElement(clear);
    expect(props.onQueryChange).toHaveBeenLastCalledWith("");

    props.onQueryChange.mockClear();
    input.focus();
    await dispatch(
      input,
      new KeyboardEvent("keydown", { key: "a", bubbles: true, cancelable: true }),
    );
    expect(props.onQueryChange).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(input);

    const escape = new KeyboardEvent("keydown", {
      key: "Escape",
      bubbles: true,
      cancelable: true,
    });
    await dispatch(input, escape);
    expect(escape.defaultPrevented).toBe(true);
    expect(props.onQueryChange).toHaveBeenCalledWith("");
    expect(document.activeElement).not.toBe(input);

    await setInputValue(input, "beta");
    expect(props.onQueryChange).toHaveBeenLastCalledWith("beta");

    const search = topbar.querySelector("search")!;
    const box = [...search.querySelectorAll<HTMLElement>("div")].find(
      (div) => div.style.cursor === "text",
    )!;
    expect(box).toBeTruthy();
    input.blur();
    await dispatch(box, new MouseEvent("click", { bubbles: true, cancelable: true }));
    expect(document.activeElement).toBe(input);

    input.blur();
    const injected = document.createElement("button");
    box.appendChild(injected);
    await dispatch(injected, new MouseEvent("click", { bubbles: true, cancelable: true }));
    expect(document.activeElement).not.toBe(input);
    injected.remove();

    input.blur();
    const text = document.createTextNode("hint");
    box.appendChild(text);
    await dispatch(text, new MouseEvent("click", { bubbles: true, cancelable: true }));
    expect(document.activeElement).toBe(input);
    text.remove();
  });

  it("shows only the current crumb in single-crumb mode and disables write actions when read-only", async () => {
    window.matchMedia = mediaStub(
      (query) => query.includes("47.99em") || query.includes("79.99em"),
    );
    const props = headerProps({ canWrite: false, navOpen: true });
    await render(createElement(BrowserHeader, props as never));
    const trail = container.querySelector('.xw-browser-topbar [aria-label="Breadcrumb"]')!;
    expect(trail.querySelectorAll("a.xw-crumb-link")).toHaveLength(0);
    expect(trail.querySelector(".xw-crumb-current")?.textContent).toBe("leaf");

    const topbar = container.querySelector(".xw-browser-topbar")!;
    const newFolder = buttonByText("New folder", topbar)!;
    expect(newFolder.disabled).toBe(true);
    expect(newFolder.getAttribute("aria-describedby")).toBe("permission-notice");
    const upload = buttonByText("Upload", topbar)!;
    expect(upload.disabled).toBe(true);
    expect(upload.getAttribute("aria-describedby")).toBe("permission-notice");
    const toggle = buttonByLabel("Toggle navigation", topbar)!;
    expect(toggle.getAttribute("aria-expanded")).toBe("true");
    const mobile = container.querySelector(".xw-mobile-topbar")!;
    const mobileNewFolder = buttonByLabel("New folder", mobile)!;
    expect(mobileNewFolder.disabled).toBe(true);
    expect(mobileNewFolder.getAttribute("aria-describedby")).toBe("permission-notice");
    const mobileUpload = buttonByLabel("Upload", mobile)!;
    expect(mobileUpload.disabled).toBe(true);
    expect(mobileUpload.getAttribute("aria-describedby")).toBe("permission-notice");
  });

  it("uses the command-key shortcut on Apple platforms", async () => {
    const original = Object.getOwnPropertyDescriptor(window.navigator, "platform");
    Object.defineProperty(window.navigator, "platform", {
      configurable: true,
      value: "MacIntel",
    });
    try {
      await render(createElement(BrowserHeader, headerProps() as never));
      expect(
        container.querySelector('.xw-browser-topbar input[aria-label="Filter files"]'),
      ).not.toBeNull();
    } finally {
      if (original) {
        Object.defineProperty(window.navigator, "platform", original);
      } else {
        Reflect.deleteProperty(window.navigator, "platform");
      }
    }
  });

  it("renders mobile filters with compact breadcrumbs only for nested folders", async () => {
    const searchRef = { current: null as HTMLInputElement | null };
    const onQueryChange = vi.fn();
    const onCrumbClick = vi.fn((event: { preventDefault: () => void }) => event.preventDefault());
    const base = {
      breadcrumbs: [{ name: "Home", path: "/" }],
      query: "",
      onQueryChange,
      searchRef,
      onCrumbClick,
    };
    await render(createElement(BrowserMobileFilters, base));
    let rootElement = container.querySelector(".xw-mobile-filters")!;
    expect(rootElement).not.toBeNull();
    expect(rootElement.querySelector('[aria-label="Breadcrumb"]')).toBeNull();
    expect(rootElement.querySelector('input[aria-label="Filter files"]')).toBe(searchRef.current);

    await render(
      createElement(BrowserMobileFilters, {
        ...base,
        breadcrumbs: [
          { name: "Home", path: "/" },
          { name: "docs", path: "/docs/" },
          { name: "leaf", path: "/docs/leaf/" },
        ],
      }),
    );
    rootElement = container.querySelector(".xw-mobile-filters")!;
    const trail = rootElement.querySelector('[aria-label="Breadcrumb"]')!;
    const links = [...trail.querySelectorAll<HTMLAnchorElement>("a.xw-crumb-link")];
    expect(links.map((link) => link.textContent)).toEqual(["docs"]);
    expect(trail.querySelector(".xw-crumb-current")?.textContent).toBe("leaf");
    await clickElement(links[0]);
    expect(onCrumbClick).toHaveBeenCalledWith(expect.anything(), "/docs/");
  });
});

describe("inspector summary, preview and actions", () => {
  const permissionsAll = { read: true, write: true, delete: true };
  const permissionsNone = { read: false, write: false, delete: false };
  const permissionsMixed = { read: true, write: false, delete: true };

  const directory: XwingFile = {
    name: "docs",
    path: "/docs/",
    kind: "directory",
    size: null,
    modified: null,
    editable: false,
  };
  const editableText: XwingFile = {
    name: "notes.txt",
    path: "/notes.txt",
    kind: "file",
    size: 1234,
    modified: "2026-08-01T12:00:00Z",
    editable: true,
  };
  const binaryFile: XwingFile = {
    name: "archive.bin",
    path: "/archive.bin",
    kind: "file",
    size: 2048,
    modified: null,
    editable: false,
  };
  const imageFile: XwingFile = {
    name: "photo.png",
    path: "/photo.png",
    kind: "file",
    size: 500,
    modified: "2026-08-01T12:00:00Z",
    editable: false,
  };

  function jsonAiResponse(text: string, ok = true, status = 200) {
    return {
      ok,
      status,
      url: "http://xwing.test/notes.txt",
      headers: new Headers({ "content-type": "text/plain" }),
      text: vi.fn(async () => text),
      json: async () => ({}),
    };
  }

  it("shows access labels for every permission combination", async () => {
    await render(
      createElement(InspectorSummary, { file: directory, permissions: permissionsNone }),
    );
    expect(container.textContent).toContain("No access");
    expect(container.textContent).toContain("Modified");
    expect(container.textContent).toContain("—");
    expect(container.textContent).toContain("—");

    await render(
      createElement(InspectorSummary, { file: directory, permissions: permissionsMixed }),
    );
    expect(container.textContent).toContain("Read · Delete");

    await render(createElement(InspectorSummary, { file: directory, permissions: permissionsAll }));
    expect(container.textContent).toContain("Read · Write · Delete");
  });

  it("shows fallback previews for folders, binary files and images", async () => {
    await render(createElement(InspectorSummary, { file: directory, permissions: permissionsAll }));
    let fallback = container.querySelector(".xw-inspector-preview--center")!;
    expect(fallback).not.toBeNull();
    expect(fallback.querySelector("svg")!.getAttribute("class")).toContain("tabler-icon-folder");
    expect(container.textContent).toContain("Folder · —");

    await render(
      createElement(InspectorSummary, { file: binaryFile, permissions: permissionsAll }),
    );
    fallback = container.querySelector(".xw-inspector-preview--center")!;
    expect(fallback).not.toBeNull();
    expect(fallback.querySelector("svg")!.getAttribute("class")).toContain("tabler-icon-file");
    expect(container.textContent).toContain("2.0 KB");

    await render(createElement(InspectorSummary, { file: imageFile, permissions: permissionsAll }));
    const image = container.querySelector(".xw-inspector-preview img")!;
    expect(image.getAttribute("src")).toBe("/photo.png");
    expect(image.getAttribute("alt")).toBe("Preview of photo.png");
  });

  it("loads editable text previews with syntax coloring and falls back on failed responses", async () => {
    const fetchMock = vi.fn(async () =>
      jsonAiResponse("# hello\nkey: value\nflag: true\n  \nplain line"),
    );
    vi.stubGlobal("fetch", fetchMock);
    await render(
      createElement(InspectorSummary, { file: editableText, permissions: permissionsAll }),
    );
    await vi.waitFor(() =>
      expect(container.querySelector(".xw-inspector-preview--code")).not.toBeNull(),
    );
    const preview = container.querySelector(".xw-inspector-preview--code")!;
    expect(preview.textContent).toContain("# hello");
    expect(preview.textContent).toContain("key: value");
    expect(preview.textContent).toContain("flag: true");
    expect(preview.textContent).toContain("plain line");
    const spans = [...preview.querySelectorAll<HTMLElement>("span")];
    expect(
      spans.some(
        (span) => span.style.color === "var(--xw-code-key)" && span.textContent === "key:",
      ),
    ).toBe(true);
    expect(
      spans.some(
        (span) => span.style.color === "var(--xw-code-string)" && span.textContent === " true",
      ),
    ).toBe(true);
    expect(spans.some((span) => span.style.color === "var(--xw-code-comment)")).toBe(true);
    expect(
      spans.some(
        (span) => span.style.color === "var(--xw-text-sec)" && span.textContent === "plain line",
      ),
    ).toBe(true);

    const request = fetchMock.mock.calls[0] as unknown as [string, RequestInit];
    expect(request[0]).toBe("/notes.txt");
    expect(new Headers(request[1].headers).get("Range")).toBe("bytes=0-600");

    const failedFetch = vi.fn(async () => jsonAiResponse("ignored", false, 500));
    vi.stubGlobal("fetch", failedFetch);
    await render(
      createElement(InspectorSummary, {
        file: { ...editableText, name: "failed.txt", path: "/failed.txt" },
        permissions: permissionsAll,
      }),
    );
    await vi.waitFor(() =>
      expect(container.querySelectorAll(".xw-inspector-preview--code div")).toHaveLength(1),
    );
    const failedResponse = await failedFetch.mock.results[0]!.value;
    expect(failedResponse.text).not.toHaveBeenCalled();
  });

  it("falls back to the icon preview when fetching a snippet fails", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => Promise.reject(new Error("network down"))),
    );
    await render(
      createElement(InspectorSummary, { file: editableText, permissions: permissionsAll }),
    );
    await vi.waitFor(() =>
      expect(container.querySelector(".xw-inspector-preview--center")).not.toBeNull(),
    );
    expect(
      container.querySelector(".xw-inspector-preview--center svg")!.getAttribute("class"),
    ).toContain("tabler-icon-file");
  });

  it("ignores late snippet responses and failures after the file changes", async () => {
    const pending = Promise.withResolvers<unknown>();
    const pendingFetch = vi.fn(async () => pending.promise);
    vi.stubGlobal("fetch", pendingFetch);
    await render(
      createElement(InspectorSummary, { file: editableText, permissions: permissionsAll }),
    );
    await vi.waitFor(() => expect(pendingFetch).toHaveBeenCalled());
    await render(createElement(InspectorSummary, { file: directory, permissions: permissionsAll }));
    await act(async () => {
      pending.resolve(jsonAiResponse("late snippet"));
      await Promise.resolve();
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(container.textContent).not.toContain("late snippet");

    const failing = Promise.withResolvers<unknown>();
    const failingFetch = vi.fn(async () => failing.promise);
    vi.stubGlobal("fetch", failingFetch);
    await render(
      createElement(InspectorSummary, { file: editableText, permissions: permissionsAll }),
    );
    await vi.waitFor(() => expect(failingFetch).toHaveBeenCalled());
    await render(
      createElement(InspectorSummary, { file: binaryFile, permissions: permissionsAll }),
    );
    await act(async () => {
      failing.reject(new Error("late failure"));
      await Promise.resolve();
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(container.querySelector(".xw-inspector-preview--center")).not.toBeNull();
  });

  it("closes the inspector summary when onClose is provided", async () => {
    const onClose = vi.fn();
    await render(
      createElement(InspectorSummary, {
        file: directory,
        permissions: permissionsAll,
        onClose,
      }),
    );
    const close = buttonByLabel("Close details")!;
    expect(close).toBeTruthy();
    await clickElement(close);
    expect(onClose).toHaveBeenCalledTimes(1);

    await render(createElement(InspectorSummary, { file: directory, permissions: permissionsAll }));
    expect(buttonByLabel("Close details")).toBeUndefined();
  });

  it("renders primary, download, rename and trash actions for each file kind", async () => {
    const onOpen = vi.fn();
    const onRename = vi.fn();
    const onDelete = vi.fn();
    const base = {
      canRename: true,
      canDelete: true,
      policyHint: "permission-notice",
      onOpen,
      onRename,
      onDelete,
    };

    await render(createElement(InspectorActions, { ...base, file: directory }));
    expect(buttonByText("Open folder")).toBeTruthy();
    expect(buttonByText("Download ZIP")).toBeUndefined();
    expect(anchorByText("Download ZIP")?.getAttribute("href")).toBe("/docs/?zip");
    expect(anchorByText("Download ZIP")?.getAttribute("download")).toBe("docs.zip");
    await clickElement(buttonByText("Open folder"));
    expect(onOpen).toHaveBeenLastCalledWith(directory);

    onOpen.mockClear();
    await render(createElement(InspectorActions, { ...base, file: editableText }));
    expect(buttonByText("Open in Editor")).toBeTruthy();
    expect(anchorByText("Download file")?.getAttribute("href")).toBe("/notes.txt");
    expect(anchorByText("Download file")?.getAttribute("download")).toBe("notes.txt");
    await clickElement(buttonByText("Open in Editor"));
    expect(onOpen).toHaveBeenLastCalledWith(editableText);
    await clickElement(buttonByText("Rename"));
    expect(onRename).toHaveBeenLastCalledWith(editableText);
    await clickElement(buttonByText("Move to trash"));
    expect(onDelete).toHaveBeenCalledWith([editableText.path]);

    await render(createElement(InspectorActions, { ...base, file: binaryFile }));
    expect(buttonByText("Open in Editor")).toBeUndefined();
    expect(buttonByText("Open folder")).toBeUndefined();
    expect(buttonByText("Download file")).toBeUndefined();
    expect(anchorByText("Download file")?.getAttribute("href")).toBe("/archive.bin");
    expect(anchorByText("Download file")?.getAttribute("download")).toBe("archive.bin");
  });

  it("copies the WebDAV URL with clipboard fallback and copies successfully", async () => {
    const onOpen = vi.fn();
    const base = {
      file: editableText,
      canRename: true,
      canDelete: true,
      policyHint: "permission-notice",
      onOpen,
      onRename: vi.fn(),
      onDelete: vi.fn(),
    };

    await render(createElement(InspectorActions, base));
    await clickElement(buttonByText("Copy WebDAV URL"));
    await vi.waitFor(() =>
      expect(clipboardWrite).toHaveBeenCalledWith(
        new URL("/notes.txt", window.location.origin).href,
      ),
    );
    await vi.waitFor(() =>
      expect(buttonByText("Copy WebDAV URL")!.innerHTML).toContain("tabler-icon-check"),
    );

    clipboardWrite.mockRejectedValueOnce(new Error("clipboard blocked"));
    const select = vi.spyOn(HTMLInputElement.prototype, "select");
    await render(createElement(InspectorActions, { ...base, key: "fallback" }));
    await clickElement(buttonByText("Copy WebDAV URL"));
    await vi.waitFor(() => expect(document.execCommand).toHaveBeenCalledWith("copy"));
    expect(select).toHaveBeenCalled();
    expect(container.querySelectorAll("input")).toHaveLength(0);
  });

  it("disables rename and trash without permission and renders compact action groups", async () => {
    const onRename = vi.fn();
    const onDelete = vi.fn();
    await render(
      createElement(InspectorActions, {
        file: editableText,
        canRename: false,
        canDelete: false,
        policyHint: "permission-notice",
        onOpen: vi.fn(),
        onRename,
        onDelete,
        compact: true,
      }),
    );
    const rename = buttonByText("Rename")!;
    const trash = buttonByText("Move to trash")!;
    expect(rename.disabled).toBe(true);
    expect(rename.getAttribute("aria-describedby")).toBe("permission-notice");
    expect(trash.disabled).toBe(true);
    expect(trash.getAttribute("aria-describedby")).toBe("permission-notice");
    await clickElement(rename);
    await clickElement(trash);
    expect(onRename).not.toHaveBeenCalled();
    expect(onDelete).not.toHaveBeenCalled();
    expect(container.querySelector(".mantine-Group-root")).not.toBeNull();
  });

  it("renders the desktop inspector pane with summary and actions", async () => {
    const onClose = vi.fn();
    const onOpen = vi.fn();
    const onRename = vi.fn();
    const onDelete = vi.fn();
    await render(
      createElement(InspectorPane, {
        file: editableText,
        permissions: permissionsMixed,
        canRename: true,
        canDelete: true,
        policyHint: "permission-notice",
        onOpen,
        onRename,
        onDelete,
        onClose,
      }),
    );
    expect(container.textContent).toContain("notes.txt");
    expect(container.textContent).toContain("Read · Delete");
    await clickElement(buttonByLabel("Close details"));
    expect(onClose).toHaveBeenCalledTimes(1);
    await clickElement(buttonByText("Open in Editor"));
    expect(onOpen).toHaveBeenCalledWith(editableText);
    await clickElement(buttonByText("Move to trash"));
    expect(onDelete).toHaveBeenCalledWith([editableText.path]);
  });
});

describe("upload controls and status bars", () => {
  it("wires desktop upload, folder menu items and tooltips", async () => {
    const onUploadFiles = vi.fn();
    const onUploadFolder = vi.fn();
    await render(
      createElement(UploadControl, {
        canWrite: true,
        policyHint: "permission-notice",
        onUploadFiles,
        onUploadFolder,
      }),
    );
    const uploadButton = buttonByText("Upload")!;
    expect(uploadButton.disabled).toBe(false);
    expect(uploadButton.getAttribute("aria-describedby")).toBeNull();
    await clickElement(uploadButton);
    expect(onUploadFiles).toHaveBeenCalledTimes(1);

    const more = buttonByLabel("More upload options")!;
    expect(more).toBeTruthy();
    await clickElement(more);
    await vi.waitFor(() =>
      expect(document.querySelectorAll('[role="menuitem"]').length).toBeGreaterThan(0),
    );
    let items = [...document.querySelectorAll<HTMLElement>('[role="menuitem"]')];
    expect(items.map((item) => item.textContent?.trim())).toEqual([
      "Upload files",
      "Upload folder",
    ]);
    const folderItem = items.find((item) => item.textContent?.includes("Upload folder"))!;
    await act(async () => {
      folderItem.click();
    });
    expect(onUploadFolder).toHaveBeenCalledTimes(1);

    await render(
      createElement(UploadControl, {
        key: "second",
        onUploadFiles,
        onUploadFolder,
      }),
    );
    await clickElement(buttonByLabel("More upload options"));
    await vi.waitFor(() =>
      expect(document.querySelectorAll('[role="menuitem"]').length).toBeGreaterThan(0),
    );
    items = [...document.querySelectorAll<HTMLElement>('[role="menuitem"]')];
    const filesItem = items.find((item) => item.textContent?.includes("Upload files"))!;
    await act(async () => {
      filesItem.click();
    });
    expect(onUploadFiles).toHaveBeenCalledTimes(2);
  });

  it("uses folder upload as the primary action and hides files from the menu", async () => {
    const onUploadFolder = vi.fn();
    await render(createElement(UploadControl, { onUploadFolder }));
    await clickElement(buttonByText("Upload"));
    expect(onUploadFolder).toHaveBeenCalledTimes(1);

    await clickElement(buttonByLabel("More upload options"));
    await vi.waitFor(() => expect(document.querySelector('[role="menuitem"]')).not.toBeNull());
    const items = [...document.querySelectorAll<HTMLElement>('[role="menuitem"]')];
    expect(items).toHaveLength(1);
    expect(items[0]!.textContent).toContain("Upload folder");
  });

  it("omits the folder menu when only file upload is available", async () => {
    const onUploadFiles = vi.fn();
    await render(createElement(UploadControl, { onUploadFiles }));
    expect(buttonByLabel("More upload options")).toBeUndefined();
    await clickElement(buttonByText("Upload"));
    expect(onUploadFiles).toHaveBeenCalledTimes(1);
  });

  it("renders full-width and disabled upload triggers", async () => {
    await render(createElement(UploadControl, { fullWidth: true }));
    const bare = buttonByText("Upload")!;
    expect(bare).toBeTruthy();
    await clickElement(bare);
    expect(bare.getAttribute("aria-describedby")).toBeNull();

    await render(
      createElement(UploadControl, {
        canWrite: false,
        policyHint: "read-only-hint",
        fullWidth: true,
        onUploadFiles: vi.fn(),
      }),
    );
    const disabled = buttonByText("Upload")!;
    expect(disabled.disabled).toBe(true);
    expect(disabled.getAttribute("aria-describedby")).toBe("read-only-hint");

    await render(
      createElement(UploadControl, {
        compact: true,
        canWrite: false,
        policyHint: "read-only-hint",
        onUploadFolder: vi.fn(),
      }),
    );
    const compactDisabled = buttonByLabel("Upload")!;
    expect(compactDisabled.disabled).toBe(true);
    expect(compactDisabled.getAttribute("aria-describedby")).toBe("read-only-hint");
  });

  it("clicks the compact upload trigger with file, folder and no callbacks", async () => {
    const onUploadFiles = vi.fn();
    await render(createElement(UploadControl, { compact: true, onUploadFiles }));
    await clickElement(buttonByLabel("Upload"));
    expect(onUploadFiles).toHaveBeenCalledTimes(1);

    const onUploadFolder = vi.fn();
    await render(createElement(UploadControl, { compact: true, onUploadFolder }));
    await clickElement(buttonByLabel("Upload"));
    expect(onUploadFolder).toHaveBeenCalledTimes(1);

    await render(createElement(UploadControl, { compact: true }));
    await clickElement(buttonByLabel("Upload"));
  });

  it("focuses the most relevant transfer and handles empty snapshots", async () => {
    const onRetry = vi.fn();
    const onCancel = vi.fn();
    await render(createElement(UploadBar, { snapshot: snapshot(), onRetry, onCancel }));
    expect(container.querySelector(".xw-upload-bar")).toBeNull();

    await render(
      createElement(UploadBar, {
        snapshot: snapshot(
          upload({ id: "done", relativePath: "done.txt", status: "completed", uploaded: 1024 }),
          upload({ id: "up", relativePath: "uploading.txt", status: "uploading", uploaded: 256 }),
          upload({ id: "fail", relativePath: "failed.txt", status: "failed" }),
        ),
        onRetry,
        onCancel,
      }),
    );
    let bar = container.querySelector(".xw-upload-bar")!;
    expect(bar.textContent).toContain("uploading.txt");
    expect(bar.textContent).not.toContain("failed.txt");

    await render(
      createElement(UploadBar, {
        snapshot: snapshot(
          upload({ id: "done2", relativePath: "done2.txt", status: "completed", uploaded: 1024 }),
          upload({ id: "queued", relativePath: "queued.txt", status: "queued", uploaded: 100 }),
          upload({
            id: "retrying",
            relativePath: "retrying.txt",
            status: "retrying",
            uploaded: 100,
          }),
        ),
        onRetry,
        onCancel,
      }),
    );
    bar = container.querySelector(".xw-upload-bar")!;
    expect(bar.textContent).toContain("queued.txt");

    await render(
      createElement(UploadBar, {
        snapshot: snapshot(
          upload({ id: "done3", relativePath: "done3.txt", status: "completed", uploaded: 1024 }),
          upload({ id: "fail2", relativePath: "failed2.txt", status: "failed" }),
        ),
        onRetry,
        onCancel,
      }),
    );
    bar = container.querySelector(".xw-upload-bar")!;
    expect(bar.textContent).toContain("failed2.txt");

    await render(
      createElement(UploadBar, {
        snapshot: snapshot(
          upload({ id: "done4", relativePath: "done4.txt", status: "completed", uploaded: 1024 }),
          upload({ id: "cancel2", relativePath: "cancelled2.txt", status: "cancelled" }),
        ),
        onRetry,
        onCancel,
      }),
    );
    bar = container.querySelector(".xw-upload-bar")!;
    expect(bar.textContent).toContain("cancelled2.txt");
  });

  it("handles zero-byte transfers without dividing by zero", async () => {
    await render(
      createElement(UploadBar, {
        snapshot: snapshot(
          upload({
            id: "zero",
            relativePath: "empty.txt",
            size: 0,
            uploaded: 0,
            status: "uploading",
          }),
        ),
        onRetry: vi.fn(),
        onCancel: vi.fn(),
      }),
    );
    const bar = container.querySelector(".xw-upload-bar")!;
    expect(bar.textContent).toContain("0 B / 0 B (0%)");
    expect(bar.textContent).toContain("Uploading…");
    expect(bar.querySelector('[role="progressbar"]')!.getAttribute("aria-valuenow")).toBe("0");
  });

  it("retries failed desktop transfers and reports completed verification", async () => {
    const onRetry = vi.fn();
    await render(
      createElement(UploadBar, {
        snapshot: snapshot(
          upload({
            id: "f1",
            relativePath: "broken.txt",
            status: "failed",
            error: "Network down",
            uploaded: 128,
            size: 1024,
          }),
        ),
        onRetry,
        onCancel: vi.fn(),
      }),
    );
    const bar = container.querySelector(".xw-upload-bar")!;
    expect(bar.textContent).toContain("broken.txt");
    expect(bar.textContent).toContain("Network down");
    expect(bar.textContent).not.toContain("SHA-256 verified");
    await clickElement(buttonByLabel("Retry broken.txt", bar));
    expect(onRetry).toHaveBeenCalledWith("f1");

    await render(
      createElement(UploadBar, {
        snapshot: snapshot(
          upload({
            id: "done",
            relativePath: "done.txt",
            status: "completed",
            uploaded: 1024,
            size: 1024,
          }),
        ),
        onRetry,
        onCancel: vi.fn(),
      }),
    );
    const completed = container.querySelector(".xw-upload-bar")!;
    expect(completed.textContent).toContain("1.0 KB / 1.0 KB (100%)");
    expect(completed.textContent).toContain("Upload complete");
    expect(completed.textContent).toContain("SHA-256 verified");
  });

  it("renders mobile upload states and triggers retry and cancel", async () => {
    const onRetry = vi.fn();
    const onCancel = vi.fn();
    await render(
      createElement(UploadBar, {
        snapshot: snapshot(
          upload({
            id: "m1",
            relativePath: "broken.txt",
            status: "failed",
            error: "Network down",
            uploaded: 128,
            size: 1024,
          }),
        ),
        variant: "mobile",
        onRetry,
        onCancel,
      }),
    );
    let bar = container.querySelector(".xw-mobile-upload-bar")!;
    expect(bar.textContent).toContain("Network down");
    expect(bar.textContent).toContain("128 B / 1.0 KB");
    await clickElement(buttonByLabel("Retry chunk", bar));
    expect(onRetry).toHaveBeenCalledWith("m1");

    await render(
      createElement(UploadBar, {
        snapshot: snapshot(
          upload({
            id: "m2",
            relativePath: "live.txt",
            status: "uploading",
            uploaded: 512,
            size: 1024,
          }),
        ),
        variant: "mobile",
        onRetry,
        onCancel,
      }),
    );
    bar = container.querySelector(".xw-mobile-upload-bar")!;
    expect(bar.textContent).toContain("Uploading…");
    await clickElement(buttonByLabel("Cancel upload", bar));
    expect(onCancel).toHaveBeenCalledWith("m2");

    await render(
      createElement(UploadBar, {
        snapshot: snapshot(
          upload({
            id: "m3",
            relativePath: "done.txt",
            status: "completed",
            uploaded: 1024,
            size: 1024,
          }),
        ),
        variant: "mobile",
        onRetry,
        onCancel,
      }),
    );
    bar = container.querySelector(".xw-mobile-upload-bar")!;
    expect(bar.textContent).toContain("Upload complete · SHA-256 verified");
  });
});

describe("transfers drawer", () => {
  async function waitForTransfers(): Promise<void> {
    await vi.waitFor(() => expect(document.body.textContent).toContain("Transfers"));
  }

  it("opens an empty drawer, shows no transfers and closes", async () => {
    const onClose = vi.fn();
    await render(
      createElement(UploadsDrawer, {
        opened: true,
        onClose,
        snapshot: snapshot(),
        onRetry: vi.fn(),
        onCancel: vi.fn(),
        onClearFinished: vi.fn(),
      }),
    );
    await waitForTransfers();
    expect(document.body.textContent).toContain("No transfers");
    expect(buttonByText("Clear finished", document.body)).toBeUndefined();
    expect(buttonByText("Upload", document.body)).toBeUndefined();
    expect(document.querySelector('[aria-label="Parallel uploads"]')).toBeNull();
    await clickElement(buttonByLabel("Close transfers", document.body));
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("shows completed transfers as verified and clears finished rows", async () => {
    const onClearFinished = vi.fn();
    await render(
      createElement(UploadsDrawer, {
        opened: true,
        onClose: vi.fn(),
        snapshot: snapshot(
          upload({
            id: "done",
            relativePath: "done.txt",
            status: "completed",
            uploaded: 1024,
            size: 1024,
          }),
        ),
        onRetry: vi.fn(),
        onCancel: vi.fn(),
        onClearFinished,
      }),
    );
    await vi.waitFor(() =>
      expect(document.body.textContent).toContain("1.0 KB · SHA-256 verified"),
    );
    expect(document.body.textContent).toContain("Done");
    expect(buttonByLabel("Retry done.txt", document.body)).toBeUndefined();
    expect(buttonByLabel("Cancel done.txt", document.body)).toBeUndefined();
    await clickElement(buttonByText("Clear finished", document.body));
    expect(onClearFinished).toHaveBeenCalledTimes(1);
  });

  it("renders failed and cancelled rows with retry controls and danger state", async () => {
    const onRetry = vi.fn();
    const onCancel = vi.fn();
    await render(
      createElement(UploadsDrawer, {
        opened: true,
        onClose: vi.fn(),
        snapshot: snapshot(
          upload({
            id: "f1",
            relativePath: "failed.txt",
            status: "failed",
            error: "Disk full",
            uploaded: 512,
            size: 1024,
          }),
          upload({
            id: "c1",
            relativePath: "cancelled.txt",
            status: "cancelled",
            uploaded: 256,
            size: 1024,
          }),
        ),
        onRetry,
        onCancel,
        onClearFinished: vi.fn(),
      }),
    );
    await vi.waitFor(() => expect(document.body.textContent).toContain("failed.txt"));
    expect(document.body.textContent).toContain("Disk full");
    expect(document.body.textContent).toContain("Upload cancelled");
    expect(buttonByText("Clear finished", document.body)).toBeTruthy();
    await clickElement(buttonByLabel("Retry failed.txt", document.body));
    await clickElement(buttonByLabel("Retry cancelled.txt", document.body));
    expect(onRetry).toHaveBeenNthCalledWith(1, "f1");
    expect(onRetry).toHaveBeenNthCalledWith(2, "c1");
    expect(buttonByLabel("Cancel failed.txt", document.body)).toBeUndefined();
    expect(buttonByLabel("Cancel cancelled.txt", document.body)).toBeUndefined();
    expect(onCancel).not.toHaveBeenCalled();
  });

  it("cancels an active transfer row", async () => {
    const onCancel = vi.fn();
    await render(
      createElement(UploadsDrawer, {
        opened: true,
        onClose: vi.fn(),
        snapshot: snapshot(
          upload({
            id: "u1",
            relativePath: "live.txt",
            status: "uploading",
            uploaded: 256,
            size: 1024,
          }),
        ),
        onRetry: vi.fn(),
        onCancel,
        onClearFinished: vi.fn(),
      }),
    );
    await vi.waitFor(() => expect(document.body.textContent).toContain("live.txt"));
    expect(buttonByText("Clear finished", document.body)).toBeUndefined();
    await clickElement(buttonByLabel("Cancel live.txt", document.body));
    expect(onCancel).toHaveBeenCalledWith("u1");
  });

  it("uploads from inside the drawer and changes parallelism", async () => {
    const onUploadFiles = vi.fn();
    const onUploadFolder = vi.fn();
    const onParallelChange = vi.fn();
    await render(
      createElement(UploadsDrawer, {
        opened: true,
        onClose: vi.fn(),
        snapshot: snapshot(),
        onRetry: vi.fn(),
        onCancel: vi.fn(),
        onClearFinished: vi.fn(),
        onUploadFiles,
        onUploadFolder,
        onParallelChange,
      }),
    );
    await vi.waitFor(() => expect(document.body.textContent).toContain("Parallel uploads"));
    await clickElement(buttonByText("Upload", document.body));
    expect(onUploadFiles).toHaveBeenCalledTimes(1);

    await clickElement(buttonByLabel("More upload options", document.body));
    await vi.waitFor(() => expect(document.querySelector("[role='menuitem']")).not.toBeNull());
    const folderItem = [...document.querySelectorAll<HTMLElement>('[role="menuitem"]')].find(
      (item) => item.textContent?.includes("Upload folder"),
    )!;
    await act(async () => {
      folderItem.click();
    });
    expect(onUploadFolder).toHaveBeenCalledTimes(1);

    await clickElement(document.querySelector<HTMLInputElement>('input[type="radio"][value="8"]'));
    expect(onParallelChange).toHaveBeenCalledWith(8);
    await clickElement(document.querySelector<HTMLInputElement>('input[type="radio"][value="1"]'));
    expect(onParallelChange).toHaveBeenLastCalledWith(1);
  });

  it("offers only folder upload in the drawer when file upload is absent", async () => {
    const onUploadFolder = vi.fn();
    await render(
      createElement(UploadsDrawer, {
        opened: true,
        onClose: vi.fn(),
        snapshot: snapshot(),
        onRetry: vi.fn(),
        onCancel: vi.fn(),
        onClearFinished: vi.fn(),
        onUploadFolder,
      }),
    );
    await vi.waitFor(() => expect(buttonByText("Upload", document.body)).toBeTruthy());
    await clickElement(buttonByText("Upload", document.body));
    expect(onUploadFolder).toHaveBeenCalledTimes(1);
    await clickElement(buttonByLabel("More upload options", document.body));
    await vi.waitFor(() => expect(document.querySelector("[role='menuitem']")).not.toBeNull());
    const items = [...document.querySelectorAll<HTMLElement>('[role="menuitem"]')];
    expect(items).toHaveLength(1);
    expect(items[0]!.textContent).toContain("Upload folder");
  });
});
