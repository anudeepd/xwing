import { act, createElement } from "../../frontend/node_modules/react";
import { createRoot } from "../../frontend/node_modules/react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "bun:test";
import { AppProviders } from "../../frontend/src/providers";
import { DataTable } from "../../frontend/src/components/ui/data-table";
import { MotionPress } from "../../frontend/src/components/ui/motion";

const columns = [
  { id: "name", header: "Name", width: "auto", cell: (row) => row.name },
  { id: "size", header: "Size", width: 80, align: "end", cell: (row) => String(row.size) },
];
const rows = [
  { id: "a", name: "Alpha", size: 1 },
  { id: "b", name: "Beta", size: 2 },
];

describe("shared admin table and motion primitives", () => {
  let container;
  let root;

  beforeEach(() => {
    globalThis.IS_REACT_ACT_ENVIRONMENT = true;
    globalThis.ResizeObserver = class {
      observe() {}
      unobserve() {}
      disconnect() {}
    };
    globalThis.requestAnimationFrame = (callback) => setTimeout(() => callback(Date.now()), 0);
    globalThis.cancelAnimationFrame = (handle) => clearTimeout(handle);
    window.matchMedia = () => ({
      matches: false,
      addEventListener() {},
      removeEventListener() {},
      addListener() {},
      removeListener() {},
    });
    const storage = new Map();
    const localStorageStub = {
      getItem: (key) => (storage.has(String(key)) ? storage.get(String(key)) : null),
      setItem: (key, value) => storage.set(String(key), String(value)),
      removeItem: (key) => storage.delete(String(key)),
      clear: () => storage.clear(),
    };
    vi.stubGlobal("localStorage", localStorageStub);
    Object.defineProperty(window, "localStorage", {
      configurable: true,
      value: localStorageStub,
    });
    container = document.createElement("div");
    document.body.append(container);
    root = createRoot(container);
  });

  afterEach(async () => {
    if (root) {
      await act(async () => {
        root.unmount();
      });
    }
    container?.remove();
    document.body.innerHTML = "";
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  async function renderTable(props = {}) {
    await act(async () => {
      root.render(
        createElement(
          AppProviders,
          null,
          createElement(DataTable, {
            label: "Test table",
            columns,
            data: rows,
            getRowId: (row) => row.id,
            ...props,
          }),
        ),
      );
    });
  }

  it("renders headers and rows inside one accessible table", async () => {
    await renderTable({
      enableRowSelection: true,
      rowMenu: (row) => createElement("button", { type: "button" }, `${row.name} actions`),
    });

    const shell = document.querySelector(".xw-table-shell");
    expect(shell).not.toBeNull();
    const tables = shell.querySelectorAll("table");
    expect(tables).toHaveLength(1);
    const table = tables[0];
    expect(table.getAttribute("aria-label")).toBe("Test table");
    expect(table.querySelector("thead")).not.toBeNull();
    expect(table.querySelector("tbody")).not.toBeNull();
    expect(table.querySelector(".xw-table-head").getAttribute("data-tone")).toBe("panel");

    const headers = [...table.querySelectorAll("thead th")];
    const firstRow = table.querySelector("tbody tr[data-row-index]");
    expect(firstRow).not.toBeNull();
    expect(headers).toHaveLength(firstRow.children.length);
    expect(headers.every((header) => header.getAttribute("scope") === "col")).toBe(true);
    expect(headers.some((header) => header.textContent.includes("Name"))).toBe(true);
    expect(table.querySelector('thead input[aria-label="Select all"]')).not.toBeNull();
  });

  it("keeps a tab stop when the active row is missing from the current rows", async () => {
    await renderTable({ activeRowId: "missing" });
    let rowElements = [...document.querySelectorAll("tbody tr[data-row-index]")];
    expect(rowElements.map((row) => row.tabIndex)).toEqual([0, -1]);

    await renderTable({ activeRowId: "b" });
    rowElements = [...document.querySelectorAll("tbody tr[data-row-index]")];
    expect(rowElements.map((row) => row.tabIndex)).toEqual([-1, 0]);

    await renderTable({ activeRowId: null });
    rowElements = [...document.querySelectorAll("tbody tr[data-row-index]")];
    expect(rowElements.map((row) => row.tabIndex)).toEqual([0, -1]);
  });

  it("keeps the motion press wrapper out of the tab order", async () => {
    await act(async () => {
      root.render(
        createElement(
          AppProviders,
          null,
          createElement(MotionPress, null, createElement("button", { type: "button" }, "Press")),
        ),
      );
    });

    const button = container.querySelector("button");
    expect(button.parentElement.getAttribute("tabindex")).toBe("-1");
    expect(container.querySelectorAll('[tabindex="0"]')).toHaveLength(0);
  });
});
