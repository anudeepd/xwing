import { act, createElement, type ReactElement } from "../../frontend/node_modules/react";
import { createRoot, type Root } from "../../frontend/node_modules/react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { AppProviders } from "../../frontend/src/providers";
import { fileFormatLabel } from "../../frontend/src/screens/browser/file-visual";
import { crumbLabel } from "../../frontend/src/screens/browser/header";
import { InspectorActions } from "../../frontend/src/screens/browser/inspector";
import { UploadBar, UploadsDrawer } from "../../frontend/src/screens/browser/uploads";
import type { UploadItem, UploadSnapshot } from "../../frontend/src/upload-manager";
import type { XwingFile } from "../../frontend/src/types";

(globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT =
  true;

const file = (overrides: Partial<XwingFile> = {}): XwingFile => ({
  name: "report.txt",
  path: "/report.txt",
  kind: "file",
  size: 1024,
  modified: null,
  editable: true,
  ...overrides,
});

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

let container: HTMLDivElement;
let root: Root;

async function render(element: ReactElement): Promise<void> {
  await act(async () => {
    root.render(createElement(AppProviders, null, element));
  });
}

function buttonsWithLabel(
  label: string,
  scope: ParentNode = container,
): HTMLButtonElement | undefined {
  return [...scope.querySelectorAll("button")].find(
    (button) => button.getAttribute("aria-label") === label,
  );
}

beforeEach(() => {
  window.matchMedia = vi.fn(() => ({
    matches: false,
    media: "",
    addEventListener() {},
    removeEventListener() {},
    addListener() {},
    removeListener() {},
    onchange: null,
    dispatchEvent() {
      return false;
    },
  })) as unknown as typeof window.matchMedia;
  container = document.createElement("div");
  document.body.append(container);
  root = createRoot(container);
});

afterEach(async () => {
  await act(async () => root.unmount());
  container.remove();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

describe("browser labels", () => {
  it("ignores inherited object keys when formatting file types", () => {
    expect(fileFormatLabel(file({ name: "report.yaml" }))).toBe("YAML");
    expect(fileFormatLabel(file({ name: "report.__proto__", editable: true }))).toBe("Text");
    expect(fileFormatLabel(file({ name: "report.__proto__", editable: false }))).toBe("__PROTO__");
    expect(fileFormatLabel(file({ name: "report.constructor", editable: false }))).toBe(
      "CONSTRUCTOR",
    );
    expect(fileFormatLabel(file({ name: "report.unknown", editable: false }))).toBe("UNKNOWN");
    expect(fileFormatLabel(file({ name: "Makefile", editable: false }))).toBe("File");
    expect(fileFormatLabel(file({ name: "Home", kind: "directory", editable: false }))).toBe(
      "Folder",
    );
  });

  it("aliases only the root crumb to Root", () => {
    expect(crumbLabel("Home", "/")).toBe("Root");
    expect(crumbLabel("Home", "/Home")).toBe("Home");
    expect(crumbLabel("docs", "/docs/")).toBe("docs");
    expect(crumbLabel("", "/docs/")).toBe("Root");
  });
});

describe("inspector actions", () => {
  it("renders a rename action that respects canRename", async () => {
    const target = file();
    const onRename = vi.fn();
    const common = {
      file: target,
      canDelete: true,
      policyHint: "permission-notice",
      onOpen: vi.fn(),
      onRename,
      onDelete: vi.fn(),
    };
    await render(createElement(InspectorActions, { ...common, canRename: true }));
    const enabled = [...container.querySelectorAll("button")].find(
      (button) => button.textContent.trim() === "Rename",
    );
    expect(enabled).toBeTruthy();
    expect(enabled.disabled).toBe(false);
    expect(enabled.getAttribute("aria-describedby")).toBeNull();
    await act(async () => enabled.click());
    expect(onRename).toHaveBeenCalledWith(target);

    onRename.mockClear();
    await render(createElement(InspectorActions, { ...common, canRename: false, compact: true }));
    const disabled = [...container.querySelectorAll("button")].find(
      (button) => button.textContent.trim() === "Rename",
    );
    expect(disabled).toBeTruthy();
    expect(disabled.disabled).toBe(true);
    expect(disabled.getAttribute("aria-describedby")).toBe("permission-notice");
    await act(async () => disabled.click());
    expect(onRename).not.toHaveBeenCalled();
  });
});

describe("upload status strip and drawer", () => {
  it("shows concrete non-completed statuses without claiming SHA-256 verification", async () => {
    const onCancel = vi.fn();
    const onRetry = vi.fn();
    await render(
      createElement(UploadBar, {
        snapshot: snapshot(upload({ status: "failed", error: "Network down" })),
        onRetry,
        onCancel,
      }),
    );
    let bar = container.querySelector(".xw-upload-bar");
    expect(bar.textContent).toContain("Network down");
    expect(bar.textContent).not.toContain("SHA-256 verified");

    await render(
      createElement(UploadBar, {
        snapshot: snapshot(
          upload({
            id: "processing",
            relativePath: "processing.txt",
            phase: "processing",
            uploaded: 512,
          }),
        ),
        onRetry,
        onCancel,
      }),
    );
    bar = container.querySelector(".xw-upload-bar");
    expect(bar.textContent).toContain("Waiting for server…");
    expect(bar.textContent).not.toContain("SHA-256 verified");
    const desktopCancel = buttonsWithLabel("Cancel processing.txt");
    expect(desktopCancel).toBeTruthy();
    await act(async () => desktopCancel.click());
    expect(onCancel).toHaveBeenCalledWith("processing");

    await render(
      createElement(UploadBar, {
        snapshot: snapshot(upload({ id: "done", status: "completed", uploaded: 1024 })),
        onRetry,
        onCancel,
      }),
    );
    bar = container.querySelector(".xw-upload-bar");
    expect(bar.textContent).toContain("1.0 KB / 1.0 KB (100%)");
    expect(bar.textContent).toContain("Upload complete");
    expect(bar.textContent).toContain("SHA-256 verified");
  });

  it("labels mobile strip phases and cancel action", async () => {
    const onCancel = vi.fn();
    const onRetry = vi.fn();
    for (const [phase, label] of [
      ["processing", "Waiting for server…"],
      ["finalizing", "Finalizing…"],
    ]) {
      await render(
        createElement(UploadBar, {
          snapshot: snapshot(upload({ id: phase, phase, uploaded: 512 })),
          variant: "mobile",
          onRetry,
          onCancel,
        }),
      );
      const bar = container.querySelector(".xw-mobile-upload-bar");
      expect(bar.textContent).toContain(label);
      expect(bar.textContent).not.toContain("SHA-256 verified");
    }
    const mobileCancel = buttonsWithLabel("Cancel upload");
    expect(mobileCancel).toBeTruthy();
    await act(async () => mobileCancel.click());
    expect(onCancel).toHaveBeenCalledWith("finalizing");

    await render(
      createElement(UploadBar, {
        snapshot: snapshot(upload({ id: "done", status: "completed", uploaded: 1024 })),
        variant: "mobile",
        onRetry,
        onCancel,
      }),
    );
    const completed = container.querySelector(".xw-mobile-upload-bar");
    expect(completed.textContent).toContain("Upload complete · SHA-256 verified");
  });

  it("labels drawer row cancel actions", async () => {
    const onCancel = vi.fn();
    await render(
      createElement(UploadsDrawer, {
        opened: true,
        onClose: vi.fn(),
        snapshot: snapshot(upload({ id: "row", relativePath: "row.txt" })),
        onRetry: vi.fn(),
        onCancel,
        onClearFinished: vi.fn(),
      }),
    );
    await vi.waitFor(() => expect(buttonsWithLabel("Cancel row.txt", document.body)).toBeTruthy());
    const cancel = buttonsWithLabel("Cancel row.txt", document.body);
    await act(async () => cancel.click());
    expect(onCancel).toHaveBeenCalledWith("row");
  });

  it("labels ignored uploads as skipped without claiming verification", async () => {
    const ignored = upload({
      id: "ignored",
      name: "Thumbs.db",
      relativePath: "Thumbs.db",
      status: "completed",
      uploaded: 0,
      ignored: true,
    });
    const onRetry = vi.fn();
    await render(
      createElement(UploadBar, {
        snapshot: snapshot(ignored),
        onRetry,
        onCancel: vi.fn(),
      }),
    );
    const desktop = container.querySelector(".xw-upload-bar")!;
    expect(desktop.textContent).toContain("0 B / 1.0 KB (0%) · Skipped");
    expect(desktop.textContent).not.toContain("SHA-256 verified");

    await render(
      createElement(UploadBar, {
        snapshot: snapshot(ignored),
        variant: "mobile",
        onRetry,
        onCancel: vi.fn(),
      }),
    );
    const mobile = container.querySelector(".xw-mobile-upload-bar")!;
    expect(mobile.textContent).toContain("Skipped");
    expect(mobile.textContent).not.toContain("SHA-256 verified");

    await render(
      createElement(UploadsDrawer, {
        opened: true,
        onClose: vi.fn(),
        snapshot: snapshot(ignored),
        onRetry,
        onCancel: vi.fn(),
        onClearFinished: vi.fn(),
      }),
    );
    await vi.waitFor(() => expect(document.body.textContent).toContain("Thumbs.db"));
    expect(document.body.textContent).toContain("Skipped");
    expect(document.body.textContent).not.toContain("SHA-256 verified");
  });
});
