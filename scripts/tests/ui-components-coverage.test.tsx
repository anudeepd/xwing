import { act, createElement, type ReactElement } from "../../frontend/node_modules/react";
import { createPortal } from "../../frontend/node_modules/react-dom/index.js";
import { createRoot } from "../../frontend/node_modules/react-dom/client";
import {
  notifications,
  notificationsStore,
} from "../../frontend/node_modules/@mantine/notifications/esm/index.mjs";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { AppProviders } from "../../frontend/src/providers";
import { AnimatedProgress } from "../../frontend/src/components/ui/animated-progress";
import { ConfirmModal } from "../../frontend/src/components/ui/confirm-modal";
import { DataTable } from "../../frontend/src/components/ui/data-table";
import { EmptyState } from "../../frontend/src/components/ui/empty-state";
import { InspectorDrawer } from "../../frontend/src/components/ui/inspector-drawer";
import { ActiveIndicator, MotionPress } from "../../frontend/src/components/ui/motion";

(globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT =
  true;

const h = createElement;

let container: HTMLDivElement;
let root: ReturnType<typeof createRoot>;
let resizeObservers: { callback: ResizeObserverCallback; observed: Element[] }[] = [];

function installMatchMedia(matches = false) {
  window.matchMedia = vi.fn((query: string) => ({
    matches: typeof matches === "function" ? matches(query) : matches,
    media: query,
    onchange: null,
    addEventListener: vi.fn(),
    removeEventListener: vi.fn(),
    addListener: vi.fn(),
    removeListener: vi.fn(),
    dispatchEvent: vi.fn(() => false),
  })) as unknown as typeof window.matchMedia;
}

function makeStorage() {
  const data = new Map<string, string>();
  return {
    getItem: (key: string) => (data.has(String(key)) ? data.get(String(key)) : null),
    setItem: (key: string, value: string) => data.set(String(key), String(value)),
    removeItem: (key: string) => data.delete(String(key)),
    clear: () => data.clear(),
    key: (index: number) => [...data.keys()][index] ?? null,
    get length() {
      return data.size;
    },
  };
}

beforeEach(() => {
  globalThis.IS_REACT_ACT_ENVIRONMENT = true;
  notifications.clean();
  resizeObservers = [];
  globalThis.ResizeObserver = class {
    callback: ResizeObserverCallback;
    observed: Element[] = [];
    constructor(callback: ResizeObserverCallback) {
      this.callback = callback;
      resizeObservers.push(
        this as unknown as { callback: ResizeObserverCallback; observed: Element[] },
      );
    }
    observe(element: Element) {
      this.observed.push(element);
    }
    unobserve() {}
    disconnect() {}
  } as unknown as typeof ResizeObserver;
  globalThis.requestAnimationFrame = (callback) => setTimeout(() => callback(Date.now()), 0);
  globalThis.cancelAnimationFrame = (handle) => clearTimeout(handle);
  installMatchMedia(false);
  const storage = makeStorage();
  vi.stubGlobal("localStorage", storage);
  Object.defineProperty(window, "localStorage", { configurable: true, value: storage });
  container = document.createElement("div");
  document.body.append(container);
  root = createRoot(container);
});

const clientHeightDescriptor = Object.getOwnPropertyDescriptor(
  HTMLElement.prototype,
  "clientHeight",
);

afterEach(async () => {
  if (clientHeightDescriptor) {
    Object.defineProperty(HTMLElement.prototype, "clientHeight", clientHeightDescriptor);
  } else {
    Reflect.deleteProperty(HTMLElement.prototype, "clientHeight");
  }
  if (root) {
    await act(async () => {
      root.unmount();
    });
  }
  notifications.clean();
  container?.remove();
  document.body.innerHTML = "";
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

async function render(element: ReactElement | null) {
  await act(async () => {
    root.render(h(AppProviders, null, element));
  });
}

async function flush(ms = 20) {
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, ms));
  });
}

const columns = [
  {
    id: "name",
    header: "Name",
    width: 120,
    cell: (row: { name: string }) => row.name,
  },
  {
    id: "owner",
    header: "Owner",
    align: "end" as const,
    ariaSort: "ascending" as const,
    cell: (row: { owner: string }) =>
      h("button", { type: "button", className: "xw-row-owner-button" }, row.owner),
  },
  {
    id: "notes",
    header: h("span", { className: "xw-notes-header" }, "Notes"),
    hideMobile: true,
    cell: (row: { notes: string }) => row.notes,
  },
];

const rows = Array.from({ length: 12 }, (_, index) => ({
  id: `row-${index}`,
  name: `File ${index}`,
  owner: `Owner ${index}`,
  notes: `Note ${index}`,
}));

async function renderTable(props: Record<string, unknown> = {}) {
  await render(
    h(DataTable, {
      label: "Coverage table",
      columns,
      data: rows,
      getRowId: (row: { id: string }) => row.id,
      ...props,
    }),
  );
}

function rowElements(): HTMLElement[] {
  return [...document.querySelectorAll<HTMLElement>("tbody tr[data-row-index]")];
}

async function dispatchKey(target: EventTarget, key: string, init: KeyboardEventInit = {}) {
  await act(async () => {
    target.dispatchEvent(
      new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...init }),
    );
  });
}

async function dispatchMouse(target: EventTarget, type: string, init: MouseEventInit = {}) {
  await act(async () => {
    target.dispatchEvent(new MouseEvent(type, { bubbles: true, cancelable: true, ...init }));
  });
}

async function dispatchFocus(target: EventTarget, type: string, relatedTarget: EventTarget | null) {
  await act(async () => {
    target.dispatchEvent(new FocusEvent(type, { bubbles: true, cancelable: true, relatedTarget }));
  });
}

describe("ui primitives", () => {
  it("clamps progress values and exposes the progressbar contract", async () => {
    await render(
      h(AnimatedProgress, { value: Number.NaN, label: "Upload", tone: "danger", height: 7 }),
    );
    let bar = document.querySelector<HTMLElement>('[role="progressbar"]');
    expect(bar?.getAttribute("aria-valuenow")).toBe("0");
    expect(bar?.getAttribute("aria-label")).toBe("Upload");

    await render(h(AnimatedProgress, { value: 150, label: "Upload", tone: "warning" }));
    bar = document.querySelector<HTMLElement>('[role="progressbar"]');
    expect(bar?.getAttribute("aria-valuenow")).toBe("100");

    await render(h(AnimatedProgress, { value: -20, label: "Upload", tone: "success" }));
    bar = document.querySelector<HTMLElement>('[role="progressbar"]');
    expect(bar?.getAttribute("aria-valuenow")).toBe("0");
  });

  it("renders an empty state without an icon slot and with an icon slot", async () => {
    await render(h(EmptyState, { title: "Nothing here" }));
    expect(document.querySelector(".xw-empty-icon")).toBeNull();
    expect(document.querySelector(".xw-empty-state")?.textContent).toContain("Nothing here");

    await render(
      h(EmptyState, {
        title: "Empty folder",
        description: "Upload a file to get started.",
        icon: h("span", null, "icon"),
        action: h("button", { type: "button" }, "Upload"),
      }),
    );
    expect(document.querySelector(".xw-empty-icon")?.textContent).toBe("icon");
    expect(document.querySelector(".xw-empty-state")?.textContent).toContain("Upload a file");
  });

  it("marks an icon-only active indicator as decorative and passes through motion press layout", async () => {
    await render(h(ActiveIndicator, null, h("span", { id: "active-child" }, "Active")));
    const withChild = document.querySelector("#active-child")?.parentElement;
    expect(withChild?.hasAttribute("aria-hidden")).toBe(false);

    await render(h(ActiveIndicator, { style: { width: "13px" } }));
    const withoutChild = document.querySelector<HTMLElement>('div[style*="13px"]');
    expect(withoutChild?.getAttribute("aria-hidden")).toBe("true");

    await render(
      h(
        MotionPress,
        { fill: true, style: { gap: "4px" } },
        h("button", { type: "button", id: "press-child" }, "Press"),
      ),
    );
    const press = document.querySelector("#press-child")?.parentElement as HTMLElement;
    expect(press.style.display).toBe("flex");
    expect(press.style.width).toBe("100%");
    expect(press.style.gap).toBe("4px");
    expect(press.getAttribute("tabindex")).toBe("-1");
  });

  it("renders confirm modal without children and with danger styling", async () => {
    const onClose = vi.fn();
    const onConfirm = vi.fn();
    await render(
      h(ConfirmModal, {
        opened: true,
        onClose,
        onConfirm,
        title: "Remove file?",
        children: null,
        danger: true,
        confirmLabel: "Remove",
        loading: false,
      }),
    );
    await vi.waitFor(() => expect(document.querySelector(".mantine-Modal-content")).not.toBeNull());
    const dialog = document.querySelector(".mantine-Modal-content") as HTMLElement;
    expect(dialog.getAttribute("role")).toBe("alertdialog");
    expect(document.querySelector(".xw-confirm-content")).toBeNull();
    expect(document.body.textContent).toContain("Remove file?");

    const confirm = [...dialog.querySelectorAll("button")].find(
      (button) => button.textContent?.trim() === "Remove",
    ) as HTMLButtonElement;
    const cancel = [...dialog.querySelectorAll("button")].find(
      (button) => button.textContent?.trim() === "Cancel",
    ) as HTMLButtonElement;
    await act(async () => cancel.click());
    expect(onClose).toHaveBeenCalledTimes(1);
    await act(async () => confirm.click());
    expect(onConfirm).toHaveBeenCalledTimes(1);
  });

  it("returns focus to cancel when confirm modal loading finishes outside the dialog", async () => {
    const outside = document.createElement("button");
    outside.textContent = "outside";
    document.body.append(outside);
    const props = {
      opened: true,
      onClose: vi.fn(),
      onConfirm: vi.fn(),
      title: "Remove file?",
    };
    await render(h(ConfirmModal, { ...props, loading: true }));
    await vi.waitFor(() => expect(document.querySelector(".mantine-Modal-content")).not.toBeNull());
    outside.focus();
    expect(document.activeElement).toBe(outside);
    await render(h(ConfirmModal, { ...props, loading: false }));
    await vi.waitFor(() => {
      const dialog = document.querySelector(".mantine-Modal-content");
      const active = document.activeElement as HTMLElement | null;
      expect(dialog?.contains(active)).toBe(true);
      expect(active?.textContent?.trim()).toBe("Cancel");
    });
  });

  it("renders inspector drawer content with a subtitle on desktop and mobile", async () => {
    const onClose = vi.fn();
    await render(
      h(
        InspectorDrawer,
        {
          opened: true,
          onClose,
          title: "File details",
          subtitle: "/docs/report.pdf",
          width: 320,
        },
        h("p", { className: "inspector-body" }, "Details body"),
      ),
    );
    await vi.waitFor(() => expect(document.querySelector(".xw-inspector-drawer")).not.toBeNull());
    expect(document.body.textContent).toContain("/docs/report.pdf");
    expect(document.querySelector(".inspector-body")?.textContent).toBe("Details body");

    installMatchMedia((query) => query.includes("max-width"));
    await render(
      h(
        InspectorDrawer,
        {
          opened: true,
          onClose,
          title: "Mobile details",
          subtitle: "/mobile/report.pdf",
        },
        h("p", { className: "inspector-body" }, "Mobile body"),
      ),
    );
    expect(document.body.textContent).toContain("/mobile/report.pdf");
  });
});

describe("toast host", () => {
  beforeEach(async () => {
    await render(null);
  });

  async function showToast(options: Record<string, unknown>) {
    await act(async () => {
      notifications.show(options as never);
    });
  }

  function toastByText(text: string): HTMLElement | undefined {
    return [...document.querySelectorAll<HTMLElement>(".xw-toast")].find((toast) =>
      toast.textContent?.includes(text),
    );
  }

  it("renders accent toasts, element titles, portal messages, and optional close controls", async () => {
    const portalTarget = document.createElement("div");
    portalTarget.className = "portal-target";
    document.body.append(portalTarget);

    await showToast({
      id: "accent-portal",
      color: "violet",
      title: h("span", { className: "empty-title" }),
      message: createPortal("Portal body", portalTarget),
      autoClose: 4000,
      withCloseButton: false,
    });
    await vi.waitFor(() => expect(document.querySelector(".xw-toast--accent")).not.toBeNull());
    const toast = document.querySelector<HTMLElement>(".xw-toast--accent")!;
    expect(toast.getAttribute("role")).toBe("status");
    expect(toast.querySelector(".xw-toast-icon")).not.toBeNull();
    expect(toast.querySelector(".empty-title")).not.toBeNull();
    expect(toast.querySelector('button[aria-label="Dismiss"]')).toBeNull();
    expect(toast.querySelector<HTMLElement>(".xw-toast-timer")?.style.animationDuration).toBe(
      "4000ms",
    );
    expect(portalTarget.textContent).toBe("Portal body");

    await showToast({
      id: "title-only",
      title: "Saved file",
      autoClose: false,
    });
    await vi.waitFor(() => expect(toastByText("Saved file")).not.toBeNull());
    const titleOnly = toastByText("Saved file")!;
    expect(titleOnly.querySelector('button[aria-label="Dismiss"]')).not.toBeNull();
    expect(titleOnly.querySelectorAll("p")).toHaveLength(1);
  });

  it("falls back to a per-tone duration when autoClose is missing and keeps custom durations", async () => {
    await showToast({ id: "missing-duration", title: "Done", autoClose: undefined });
    await vi.waitFor(() => expect(toastByText("Done")).not.toBeNull());
    let timer = toastByText("Done")!.querySelector<HTMLElement>(".xw-toast-timer");
    expect(timer?.style.animationDuration).toBe("4000ms");

    await showToast({ id: "custom-duration", title: "Custom", autoClose: 2500 });
    await vi.waitFor(() => expect(toastByText("Custom")).not.toBeNull());
    timer = toastByText("Custom")!.querySelector<HTMLElement>(".xw-toast-timer");
    expect(timer?.style.animationDuration).toBe("2500ms");

    await showToast({ id: "error-duration", color: "red", title: "Failed", autoClose: NaN });
    await vi.waitFor(() => expect(toastByText("Failed")).not.toBeNull());
    timer = toastByText("Failed")!.querySelector<HTMLElement>(".xw-toast-timer");
    expect(timer?.style.animationDuration).toBe("6000ms");
    expect(toastByText("Failed")?.getAttribute("role")).toBe("alert");
  });

  it("pauses the toast timer on hover and focus and resumes when interactions end", async () => {
    await showToast({ id: "interactive", title: "Interactive", autoClose: 4000 });
    await vi.waitFor(() => expect(toastByText("Interactive")).not.toBeNull());
    const toast = toastByText("Interactive")!;
    const card = toast.querySelector<HTMLElement>(".xw-toast-card")!;
    const timer = toast.querySelector<HTMLElement>(".xw-toast-timer")!;
    expect(timer.style.animationPlayState).toBe("running");

    await dispatchMouse(toast, "mouseover", { relatedTarget: null });
    expect(timer.style.animationPlayState).toBe("paused");
    await dispatchMouse(toast, "mouseout", { relatedTarget: null });
    expect(timer.style.animationPlayState).toBe("running");

    await dispatchMouse(toast, "mouseover", { relatedTarget: document.body });
    expect(timer.style.animationPlayState).toBe("paused");
    await dispatchMouse(toast, "mouseout", { relatedTarget: document.body });
    expect(timer.style.animationPlayState).toBe("running");

    await dispatchMouse(toast, "mouseover", { relatedTarget: card });
    expect(timer.style.animationPlayState).toBe("running");
    await dispatchMouse(toast, "mouseout", { relatedTarget: card });
    expect(timer.style.animationPlayState).toBe("running");

    await dispatchFocus(toast, "focusin", document.body);
    expect(timer.style.animationPlayState).toBe("paused");
    await dispatchFocus(toast, "focusout", null);
    expect(timer.style.animationPlayState).toBe("running");

    await dispatchFocus(toast, "focusin", card);
    expect(timer.style.animationPlayState).toBe("running");
    await dispatchFocus(toast, "focusout", card);
    expect(timer.style.animationPlayState).toBe("running");
  });

  it("dismisses toasts from the close button and when their timer elapses", async () => {
    await showToast({ id: "close-click", title: "Close me", autoClose: 5000 });
    await vi.waitFor(() => expect(toastByText("Close me")).not.toBeNull());
    const dismiss = toastByText("Close me")!.querySelector<HTMLButtonElement>(
      'button[aria-label="Dismiss"]',
    )!;
    await act(async () => dismiss.click());
    await vi.waitFor(() => expect(notificationsStore.getState().notifications).toHaveLength(0), {
      timeout: 5000,
    });

    await showToast({ id: "auto-dismiss", title: "Auto dismiss", autoClose: 20 });
    await vi.waitFor(() => expect(toastByText("Auto dismiss")).not.toBeNull());
    await vi.waitFor(() => expect(notificationsStore.getState().notifications).toHaveLength(0), {
      timeout: 5000,
    });
  });
});

describe("data table", () => {
  it("renders headers, responsive column metadata, empty state, and scroll cues", async () => {
    await renderTable({ headTone: "canvas", maxHeight: 320, activeRowId: "row-2" });
    const table = document.querySelector(".xw-table");
    expect(table?.getAttribute("aria-label")).toBe("Coverage table");
    expect(document.querySelector(".xw-table-head")?.getAttribute("data-tone")).toBe("canvas");
    const cols = [...document.querySelectorAll("colgroup col")];
    expect(cols).toHaveLength(columns.length);
    expect((cols[0] as HTMLElement).style.width).toBe("120px");
    expect((cols[1] as HTMLElement).style.width).toBe("");
    expect(document.querySelector('[aria-sort="ascending"]')).not.toBeNull();
    expect(document.querySelector('[data-hide-mobile="true"]')).not.toBeNull();
    const rowNodes = rowElements();
    expect(rowNodes).toHaveLength(rows.length);
    expect(rowNodes[2].tabIndex).toBe(0);
    expect(rowNodes[0].tabIndex).toBe(-1);

    const scroll = document.querySelector(".xw-table-scroll") as HTMLElement;
    Object.defineProperty(scroll, "scrollHeight", { configurable: true, value: 1000 });
    Object.defineProperty(scroll, "clientHeight", { configurable: true, value: 400 });
    scroll.scrollTop = 50;
    await act(async () => {
      scroll.dispatchEvent(new Event("scroll", { bubbles: true }));
    });
    expect(document.querySelector(".xw-table-shell")?.getAttribute("data-scroll-top")).toBe("true");
    expect(document.querySelector(".xw-table-viewport")?.getAttribute("data-scroll-bottom")).toBe(
      "true",
    );
    expect(document.querySelector(".xw-table-scroll-cue")?.textContent).toContain(
      "Scroll for more",
    );

    scroll.scrollTop = 0;
    await act(async () => {
      scroll.dispatchEvent(new Event("scroll", { bubbles: true }));
    });
    expect(document.querySelector(".xw-table-shell")?.getAttribute("data-scroll-top")).toBeNull();
    scroll.scrollTop = 600;
    await act(async () => {
      scroll.dispatchEvent(new Event("scroll", { bubbles: true }));
    });
    expect(document.querySelector(".xw-table-scroll-cue")).toBeNull();

    await renderTable({ data: [] });
    expect(document.querySelector(".xw-empty-state")?.textContent).toContain("Nothing here yet");
    expect(document.querySelector(".xw-empty-icon")).toBeNull();
  });

  it("handles an environment without ResizeObserver", async () => {
    globalThis.ResizeObserver = undefined as unknown as typeof ResizeObserver;
    await renderTable();
    expect(rowElements()).toHaveLength(rows.length);
  });

  it("stops late resize observer callbacks once the table is unmounted", async () => {
    await renderTable();
    expect(resizeObservers.length).toBeGreaterThan(0);
    const callback = resizeObservers[0].callback;
    await act(async () => root.unmount());
    await act(async () => {
      callback([] as unknown as ResizeObserverEntry[], {} as ResizeObserver);
    });
    // Recreate a root so afterEach unmount stays valid.
    root = createRoot(container);
    expect(document.querySelector(".xw-table")).toBeNull();
  });

  it("supports uncontrolled row selection with header, row, cell, and icon toggles", async () => {
    const onRowSelectionChange = vi.fn();
    await renderTable({
      enableRowSelection: true,
      onRowSelectionChange,
      selectionLabel: (row: { name: string }) => `Choose ${row.name}`,
    });
    const selectAll = document.querySelector<HTMLInputElement>(
      'thead input[aria-label="Select all"]',
    )!;
    await act(async () => selectAll.click());
    expect(rowElements().every((row) => row.getAttribute("aria-selected") === "true")).toBe(true);
    expect(rowElements()[0].getAttribute("data-selected")).toBe("true");
    expect(rowElements()[0].style.boxShadow).toContain("inset 2px 0 0");
    expect(onRowSelectionChange).toHaveBeenCalledWith(
      Object.fromEntries(rows.map((row) => [row.id, true])),
    );

    await act(async () => selectAll.click());
    expect(rowElements().every((row) => row.getAttribute("aria-selected") === "false")).toBe(true);
    expect(onRowSelectionChange).toHaveBeenLastCalledWith({});

    const firstCheckbox = document.querySelector<HTMLInputElement>(
      'tbody input[aria-label="Choose File 0"]',
    )!;
    await act(async () => firstCheckbox.click());
    expect(rowElements()[0].getAttribute("aria-selected")).toBe("true");
    await act(async () => firstCheckbox.click());
    expect(rowElements()[0].getAttribute("aria-selected")).toBe("false");

    const cell = document.querySelector<HTMLElement>("tbody td[data-selection-cell]")!;
    await dispatchMouse(cell, "click");
    expect(rowElements()[0].getAttribute("aria-selected")).toBe("true");

    const icon = cell.querySelector("svg")!;
    await dispatchMouse(icon, "click");
    expect(rowElements()[0].getAttribute("aria-selected")).toBe("false");

    const outsideDoubleClick = vi.fn();
    document.body.addEventListener("dblclick", outsideDoubleClick);
    await dispatchMouse(cell, "dblclick");
    document.body.removeEventListener("dblclick", outsideDoubleClick);
    expect(outsideDoubleClick).not.toHaveBeenCalled();
  });

  it("uses controlled selection callbacks and shift-range selection", async () => {
    const onRowRangeSelect = vi.fn();
    const onRowSelectionChange = vi.fn();
    await renderTable({
      enableRowSelection: true,
      rowSelection: { "row-0": true },
      onRowSelectionChange,
    });
    expect(rowElements()[0].getAttribute("aria-selected")).toBe("true");
    const selectedCheckbox = document.querySelector<HTMLInputElement>(
      'tbody input[aria-label="Select row-0"]',
    )!;
    await act(async () => selectedCheckbox.click());
    expect(onRowSelectionChange).toHaveBeenCalledWith({});

    await renderTable({
      enableRowSelection: true,
      selectionAnchorId: "row-2",
      onRowRangeSelect,
    });
    const target = rowElements()[4];
    await dispatchKey(target, "ArrowDown", { shiftKey: true });
    expect(onRowRangeSelect).toHaveBeenCalledWith(
      { "row-2": true, "row-3": true, "row-4": true, "row-5": true },
      "row-2",
    );

    onRowRangeSelect.mockClear();
    await renderTable({ enableRowSelection: true });
    await dispatchKey(rowElements()[3], "ArrowUp", { shiftKey: true });
    expect(rowElements()[2].getAttribute("aria-selected")).toBe("true");
    expect(rowElements()[3].getAttribute("aria-selected")).toBe("true");
    expect(rowElements()[1].getAttribute("aria-selected")).toBe("false");

    // Shift without selection and non-shift navigation do not range-select.
    await renderTable({ enableRowSelection: false });
    await dispatchKey(rowElements()[3], "ArrowUp", { shiftKey: true });
    expect(rowElements()[2].getAttribute("aria-selected")).toBeNull();
  });

  it("navigates rows with keyboard keys, updates active row, and focuses the target", async () => {
    const onActiveRowChange = vi.fn();
    await renderTable({ enableRowSelection: true, onActiveRowChange });
    let target = rowElements()[0];

    async function navigate(index: number, key: string) {
      await dispatchKey(rowElements()[index], key);
      await flush(15);
    }

    await dispatchKey(target, "a");
    expect(onActiveRowChange).not.toHaveBeenCalled();

    await navigate(0, "ArrowDown");
    expect(onActiveRowChange).toHaveBeenLastCalledWith("row-1");
    expect(document.activeElement).toBe(rowElements()[1]);

    await navigate(1, "ArrowUp");
    expect(onActiveRowChange).toHaveBeenLastCalledWith("row-0");
    await navigate(0, "End");
    expect(onActiveRowChange).toHaveBeenLastCalledWith("row-11");
    expect(document.activeElement).toBe(rowElements()[11]);
    await navigate(11, "Home");
    expect(onActiveRowChange).toHaveBeenLastCalledWith("row-0");
    await navigate(0, "PageDown");
    expect(onActiveRowChange).toHaveBeenLastCalledWith("row-8");
    expect(document.activeElement).toBe(rowElements()[8]);
    await navigate(8, "PageUp");
    expect(onActiveRowChange).toHaveBeenLastCalledWith("row-0");

    // Space toggles selection.
    await dispatchKey(rowElements()[0], " ");
    expect(rowElements()[0].getAttribute("aria-selected")).toBe("true");

    // Already-active target does not emit another active-row change.
    onActiveRowChange.mockClear();
    await renderTable({ enableRowSelection: true, onActiveRowChange, activeRowId: "row-0" });
    await dispatchKey(rowElements()[0], "Home");
    expect(onActiveRowChange).not.toHaveBeenCalled();

    // Enter opens or clicks rows, preferring onRowOpen.
    const onRowOpen = vi.fn();
    const onRowClick = vi.fn();
    await renderTable({ onRowOpen, onRowClick });
    await dispatchKey(rowElements()[0], "Enter");
    expect(onRowOpen).toHaveBeenCalledWith(rows[0]);
    expect(onRowClick).not.toHaveBeenCalled();

    await renderTable({ onRowClick });
    await dispatchKey(rowElements()[0], "Enter");
    expect(onRowClick).toHaveBeenCalledWith(rows[0]);

    const noHandlerActive = vi.fn();
    await renderTable({ onActiveRowChange: noHandlerActive });
    await dispatchKey(rowElements()[0], "Enter");

    // Events from children do not activate the row.
    const childClick = vi.fn();
    await renderTable({ onRowClick: childClick });
    const innerButton = document.querySelector<HTMLButtonElement>(".xw-row-owner-button")!;
    await dispatchKey(innerButton, "Enter");
    expect(childClick).not.toHaveBeenCalled();
  });

  it("ignores row keyboard events that are prevented, empty, from non-rows, or malformed", async () => {
    const onActiveRowChange = vi.fn();
    await renderTable({ enableRowSelection: true, onActiveRowChange });

    const prevented = new KeyboardEvent("keydown", {
      key: "ArrowDown",
      bubbles: true,
      cancelable: true,
    });
    prevented.preventDefault();
    await act(async () => rowElements()[0].dispatchEvent(prevented));
    expect(rowElements()[0].getAttribute("tabindex")).toBe("0");

    // A target outside any indexed row (header checkbox) is ignored.
    const headerCheckbox = document.querySelector<HTMLInputElement>(
      'thead input[aria-label="Select all"]',
    )!;
    await dispatchKey(headerCheckbox, "ArrowDown");

    // A non-HTMLElement target is ignored.
    const icon = document.querySelector<SVGElement>("tbody td[data-selection-cell] svg")!;
    await dispatchKey(icon, "ArrowDown");

    // A row with a non-numeric index is ignored.
    const malformed = document.createElement("tr");
    malformed.dataset.rowIndex = "not-a-number";
    document.querySelector("tbody")!.append(malformed);
    await dispatchKey(malformed, "ArrowDown");

    await renderTable({ data: [], enableRowSelection: true });
    const scroll = document.querySelector<HTMLElement>(".xw-table-scroll")!;
    await dispatchKey(scroll, "ArrowDown");
    expect(onActiveRowChange).not.toHaveBeenCalled();
  });

  it("handles row mouse down and click interactions", async () => {
    const onRowClick = vi.fn();
    await renderTable({ enableRowSelection: true, onRowClick });
    const row = rowElements()[0];
    const textCell = row.children[1] as HTMLElement;

    await dispatchMouse(textCell, "mousedown", { button: 0 });
    expect(document.activeElement).toBe(row);

    const button = row.querySelector<HTMLButtonElement>(".xw-row-owner-button")!;
    await dispatchMouse(button, "mousedown", { button: 0 });
    expect(document.activeElement).toBe(row);

    await dispatchMouse(row, "mousedown", { button: 2 });
    const icon = row.querySelector("svg")!;
    await dispatchMouse(icon, "mousedown", { button: 0 });
    expect(document.activeElement).toBe(row);

    await dispatchMouse(textCell, "click");
    expect(onRowClick).toHaveBeenCalledWith(rows[0], expect.any(Object));

    // Row menu cell does not forward clicks or double-clicks to the row.
    const rowMenu = (entry: (typeof rows)[number]) =>
      h("button", { type: "button", className: "xw-row-menu-button" }, `${entry.name} actions`);
    await renderTable({ onRowClick, rowMenu });
    onRowClick.mockClear();
    const menuCell = document.querySelector<HTMLElement>("tbody td[data-actions-cell]")!;
    await dispatchMouse(menuCell.querySelector("button")!, "click");
    expect(onRowClick).not.toHaveBeenCalled();

    const outsideMenuDoubleClick = vi.fn();
    document.body.addEventListener("dblclick", outsideMenuDoubleClick);
    await dispatchMouse(menuCell, "dblclick");
    document.body.removeEventListener("dblclick", outsideMenuDoubleClick);
    expect(outsideMenuDoubleClick).not.toHaveBeenCalled();

    await renderTable({ enableRowSelection: false });
    const disabledRow = rowElements()[0];
    const disabledEvent = new MouseEvent("mousedown", {
      bubbles: true,
      cancelable: true,
      button: 0,
    });
    await act(async () => {
      disabledRow.children[1].dispatchEvent(disabledEvent);
    });
    expect(disabledEvent.defaultPrevented).toBe(false);
  });

  it("renders virtualized rows and updates padding when scrolled", async () => {
    const virtualRows = Array.from({ length: 40 }, (_, index) => ({
      id: `virt-${index}`,
      name: `Virt ${index}`,
      owner: `Virt owner ${index}`,
      notes: `Virt note ${index}`,
    }));
    Object.defineProperty(HTMLElement.prototype, "clientHeight", {
      configurable: true,
      get() {
        return (this as HTMLElement).classList?.contains("xw-table-scroll") ? 500 : 0;
      },
    });
    await renderTable({ data: virtualRows, virtualized: true, enableRowSelection: true });
    const scroll = document.querySelector<HTMLElement>(".xw-table-scroll")!;
    // Let the virtualizer measure its initial viewport and render the slice.
    await flush(40);
    let rendered = rowElements();
    expect(rendered.length).toBeGreaterThan(0);
    expect(rendered.length).toBeLessThan(virtualRows.length);

    // Scroll into the middle so both spacer rows are needed.
    scroll.scrollTop = 700;
    await act(async () => {
      scroll.dispatchEvent(new Event("scroll", { bubbles: true }));
    });
    await flush(40);
    rendered = rowElements();
    expect(rendered.length).toBeGreaterThan(0);
    const tbody = document.querySelector("tbody")!;
    const spacerRows = [...tbody.querySelectorAll('tr[aria-hidden="true"]')];
    expect(spacerRows.length).toBeGreaterThan(0);

    // Virtualized keyboard navigation calls scrollToIndex.
    const onActiveRowChange = vi.fn();
    await renderTable({
      data: virtualRows,
      virtualized: true,
      onActiveRowChange,
    });
    await flush(40);
    const firstRendered = rowElements()[0];
    await dispatchKey(firstRendered, "End");
    expect(onActiveRowChange).toHaveBeenCalledWith("virt-39");
    await flush(40);

    // Empty data still renders the empty state even when virtualized.
    await renderTable({ data: [], virtualized: true, emptyState: h("p", null, "No virtual rows") });
    expect(document.body.textContent).toContain("No virtual rows");
  });

  it("keeps recursion bounded when a requested row is not yet rendered", async () => {
    Object.defineProperty(HTMLElement.prototype, "clientHeight", {
      configurable: true,
      get() {
        return (this as HTMLElement).classList?.contains("xw-table-scroll") ? 500 : 0;
      },
    });
    await renderTable({ virtualized: true, data: rows });
    await flush(20);
    const row = rowElements()[0];
    await act(async () => {
      row.dispatchEvent(
        new KeyboardEvent("keydown", { key: "End", bubbles: true, cancelable: true }),
      );
    });
    // Remove the rows immediately, before requestAnimationFrame fires.
    await act(async () => root.unmount());
    await flush(80);
    root = createRoot(container);
    expect(document.querySelector(".xw-table")).toBeNull();
  });
});
