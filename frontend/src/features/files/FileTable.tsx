import React, { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { AnimatePresence } from "motion/react";
import * as m from "motion/react-m";
import { ActionIcon, Anchor, Button, Checkbox, Tooltip } from "@mantine/core";
import {
  IconDotsVertical,
  IconDownload,
  IconEdit,
  IconFolder,
  IconPencil,
  IconTrash,
  IconUpload,
} from "@tabler/icons-react";
import {
  createColumnHelper,
  flexRender,
  getCoreRowModel,
  useReactTable,
} from "@tanstack/react-table";
import type { ColumnDef, Row, RowData } from "@tanstack/react-table";
import { useVirtualizer } from "@tanstack/react-virtual";
import type { Virtualizer } from "@tanstack/react-virtual";
import { formatBytes, formatDate, prefersReducedMotion } from "../../format";
import type { SortEntry, SortKey } from "../../sort";
import type { XwingBootstrapV1, XwingFile } from "../../types";
import { ErrorDetails } from "../../components/ErrorDetails";
import { FileIcon } from "./FileIcon";
import type { FailureNotice } from "./api";

type Permissions = XwingBootstrapV1["permissions"];
type SelectionGesture = { range: boolean; additive: boolean };
type MoveDirection = "next" | "previous" | "first" | "last";

/** A queued arrival-focus request, resolved against this table's rows. */
export type PendingFocusTarget =
  | { kind: "path"; path: string | null; fallbackToFirst: boolean }
  | { kind: "name"; name: string };

/** Everything a row (rendered through TanStack cell definitions) needs. */
export interface FileTableMeta {
  selected: Set<string>;
  permissions: Permissions;
  policyHint: string | undefined;
  onToggleFile: (file: XwingFile, index: number, gesture: SelectionGesture) => void;
  onOpenFile: (file: XwingFile) => void;
  onRenameFile: (file: XwingFile) => void;
  onDeleteFile: (file: XwingFile) => void;
  onDeleteKeyFile: (file: XwingFile) => void;
  onClearSelection: () => void;
  arrivingNames: Set<string>;
  loading: boolean;
  actionsPath: string | null;
  onToggleActions: (file: XwingFile) => void;
  onOpenActions: (file: XwingFile) => void;
  onOpenActionsAt: (file: XwingFile, point: { x: number; y: number }) => void;
  onCloseActions: (file: XwingFile) => void;
  actionsAnchor: { x: number; y: number } | null;
  registerActionsDismiss: (path: string, dismiss: (() => void) | undefined) => void;
  dismissActions: (file: XwingFile) => void;
  tabStopPath: string | null;
  onFocusRow: (path: string) => void;
  onMoveFocus: (fromIndex: number, direction: MoveDirection) => void;
  dialogOpen: boolean;
}

type FileTableMetaFor<TData extends RowData> = TData extends RowData ? FileTableMeta : FileTableMeta;

declare module "@tanstack/react-table" {
  interface TableMeta<TData extends RowData> {
    fileTable: FileTableMetaFor<TData> | undefined;
  }
}

const ROW_ACTION_KEYS: Record<string, true> = {
  Enter: true,
  " ": true,
  F2: true,
  Delete: true,
  F10: true,
  ContextMenu: true,
};
const ROW_MOVE_KEYS: Record<string, MoveDirection> = {
  Home: "first",
  End: "last",
  ArrowDown: "next",
  ArrowUp: "previous",
};
const EASE_OUT: [number, number, number, number] = [0.16, 1, 0.3, 1];
/** Listings at least this long virtualize (when the container has height). */
const VIRTUAL_MIN_ROWS = 100;
const ROW_HEIGHT = 42;

function presenceDuration(reduced: boolean, seconds = 0.18): number {
  return reduced ? 0 : seconds;
}

/** Where a row's context menu, the `⋮` popover and Shift+F10 all land. The item
 *  set is queried per call because the menu's content is swapped for another row:
 *  a policy-disabled entry is a real `disabled` button and stays out of the walk. */
function moveMenuFocus(menu: HTMLElement, to: MoveDirection): void {
  const items = [...menu.querySelectorAll<HTMLElement>("button:not([disabled]), a[href]")];
  if (to === "first") {
    items[0]?.focus();
    return;
  }
  if (to === "last") {
    items[items.length - 1]?.focus();
    return;
  }
  const current = items.indexOf(document.activeElement as HTMLElement);
  const step = to === "next" ? 1 : -1;
  items[(current + step + items.length) % items.length]?.focus();
}

interface RowActionsCellProps {
  file: XwingFile;
  meta: FileTableMeta;
  anchor: { x: number; y: number } | null;
}

function RowActionsCell({ file, meta, anchor }: RowActionsCellProps): React.JSX.Element {
  const actionsOpen = meta.actionsPath === file.path;
  const canRename = meta.permissions.write && meta.permissions.delete;
  const reduced = prefersReducedMotion();
  const actionsTrigger = useRef<HTMLButtonElement>(null);
  const actionsCell = useRef<HTMLSpanElement>(null);
  const actionsMenu = useRef<HTMLDivElement>(null);
  // What had focus when the menu opened: where focus goes back to when it goes.
  const opener = useRef<HTMLElement | null>(null);
  const dismissRef = useRef<(() => void) | null>(null);
  const [menuBox, setMenuBox] = useState<{ left: number; top: number; above: boolean } | null>(null);
  // A closed row renders no portal at all: a portal per file was a tenth of a
  // 3000-row listing's mount time. It stays mounted from the moment the menu
  // opens until its exit finishes, which is the only time it has anything to
  // animate.
  const [menuMounted, setMenuMounted] = useState(false);
  if (actionsOpen && !menuMounted) setMenuMounted(true);

  // The menu goes away and focus goes back to where it was when the menu opened:
  // the row for a right click or Shift+F10, the `⋮` for a click on it. That is
  // the element that invoked the menu, so it is also what a dialog an entry
  // opens restores to when cancelled. An opener that is gone, or not inside
  // this row, falls back to the trigger.
  const dismissMenu = (): void => {
    const trigger = actionsTrigger.current;
    const row = trigger?.closest<HTMLElement>(".file-row");
    const back = opener.current;
    (back && back.isConnected && row?.contains(back) ? back : trigger)?.focus({ preventScroll: true });
    meta.onCloseActions(file);
  };
  dismissRef.current = dismissMenu;

  useEffect(() => {
    meta.registerActionsDismiss(file.path, dismissMenu);
    return () => {
      meta.registerActionsDismiss(file.path, undefined);
    };
    // Registration only needs the latest dismiss closure per path.
  }, [file.path, actionsOpen]);

  // Opening the menu moves focus to its first enabled item, and whatever had it
  // goes in `opener`. It is `fixed` and portalled to the body rather than
  // positioned inside the row, because a right click opens it *at the pointer*.
  // The measured box is deliberately not reset when the menu closes: it leaves
  // through AnimatePresence, so a reset repainted the leaving menu elsewhere.
  useLayoutEffect(() => {
    const leaving = actionsMenu.current;
    if (!actionsOpen) {
      opener.current = null;
      if (leaving) {
        leaving.removeAttribute("id");
        leaving.style.pointerEvents = "none";
      }
      return;
    }
    const menu = leaving!;
    if (!opener.current) {
      const active = document.activeElement;
      opener.current = active instanceof HTMLElement && !menu.contains(active) ? active : null;
    }
    const EDGE = 8;
    const place = (): void => {
      const width = menu.offsetWidth;
      const height = menu.offsetHeight;
      const viewportWidth = window.innerWidth;
      const viewportHeight = window.innerHeight;
      // The trigger renders beside the cell it anchors to, so it is mounted
      // whenever this placement runs.
      const triggerRect = actionsTrigger.current!.getBoundingClientRect();
      let left: number;
      let top: number;
      if (anchor) {
        left = anchor.x + width + EDGE > viewportWidth ? anchor.x - width : anchor.x;
        top = anchor.y;
      } else {
        left = triggerRect.right - width;
        top = triggerRect.bottom + 4;
      }
      const header = document.querySelector<HTMLElement>(".file-table .table-head");
      const ceiling = header ? header.getBoundingClientRect().bottom : EDGE;
      const above = top + height + EDGE > viewportHeight;
      const flipped = above && ((anchor ? anchor.y : top) - height - EDGE) >= ceiling;
      top = flipped ? (anchor ? anchor.y - height : top - height - 8) : top;
      const box = {
        left: Math.round(Math.min(Math.max(left, EDGE), Math.max(EDGE, viewportWidth - width - EDGE))),
        top: Math.round(Math.min(Math.max(top, EDGE), Math.max(EDGE, viewportHeight - height - EDGE))),
        above: flipped,
      };
      menu.style.left = `${box.left}px`;
      menu.style.top = `${box.top}px`;
      setMenuBox(box);
    };
    place();
    moveMenuFocus(menu, "first");
    const scroller = actionsTrigger.current?.closest<HTMLElement>(".file-table")
      ?? actionsCell.current?.closest<HTMLElement>(".file-table")
      ?? null;
    const scrolledFrom = scroller?.scrollTop ?? 0;
    const onScroll = (event: Event): void => {
      if (menu.contains(event.target as Node)) return;
      if (scroller && Math.abs(scroller.scrollTop - scrolledFrom) < 1) return;
      dismissRef.current?.();
    };
    window.addEventListener("scroll", onScroll, true);
    window.addEventListener("resize", place);
    return () => {
      window.removeEventListener("scroll", onScroll, true);
      window.removeEventListener("resize", place);
    };
    // `meta` is rebuilt per render; the placement inputs are the four below.
  }, [actionsOpen, file.path, anchor, menuMounted]);

  return (
    <span
      ref={actionsCell}
      className={`row-actions${actionsOpen ? " actions-open" : ""}`}
      role="cell"
      onBlur={(event) => {
        const target = event.relatedTarget as Node | null;
        if (!event.currentTarget.contains(target) && !actionsMenu.current?.contains(target)) {
          meta.onCloseActions(file);
        }
      }}
    >
      <Tooltip label={`Actions for ${file.name}`} events={{ hover: true, focus: true, touch: true }}>
        <ActionIcon
          ref={actionsTrigger}
          className="row-trigger"
          variant="subtle"
          color="gray"
          size={28}
          aria-label={`Actions for ${file.name}`}
          aria-haspopup="menu"
          aria-expanded={actionsOpen}
          aria-controls={actionsOpen ? "row-actions-menu" : undefined}
          onClick={(event) => {
            event.stopPropagation();
            meta.onToggleActions(file);
          }}
        >
          <IconDotsVertical size={16} stroke={1.8} aria-hidden />
        </ActionIcon>
      </Tooltip>
      {menuMounted ? createPortal(
        <AnimatePresence onExitComplete={() => setMenuMounted(false)}>
          {actionsOpen ? (
            <m.div
              id="row-actions-menu"
              ref={actionsMenu}
              role="menu"
              aria-label={`Actions for ${file.name}`}
              className={`row-actions-menu${menuBox?.above ? " above origin-bottom-left" : ""}`}
              style={{ left: menuBox?.left ?? -9999, top: menuBox?.top ?? -9999 }}
              initial={reduced ? false : { opacity: 0, y: 10, scale: 0.97 }}
              animate={{ opacity: 1, y: 0, scale: 1 }}
              exit={reduced ? { opacity: 0 } : { opacity: 0, y: 4, scale: 0.98, transition: { duration: presenceDuration(reduced, 0.12), ease: EASE_OUT } }}
              transition={{ duration: presenceDuration(reduced, 0.18), ease: EASE_OUT }}
              onKeyDown={(event) => {
                if (event.key === "Escape") {
                  event.preventDefault();
                  event.stopPropagation();
                  dismissMenu();
                  return;
                }
                if (event.key === "Tab") {
                  dismissMenu();
                  return;
                }
                if (event.key === "ArrowDown") { event.preventDefault(); moveMenuFocus(event.currentTarget, "next"); }
                else if (event.key === "ArrowUp") { event.preventDefault(); moveMenuFocus(event.currentTarget, "previous"); }
                else if (event.key === "Home") { event.preventDefault(); moveMenuFocus(event.currentTarget, "first"); }
                else if (event.key === "End") { event.preventDefault(); moveMenuFocus(event.currentTarget, "last"); }
              }}
            >
              <Button
                type="button"
                variant="subtle"
                role="menuitem"
                className="menu-item"
                aria-label={`Rename ${file.name}`}
                disabled={!canRename}
                aria-describedby={!canRename ? meta.policyHint : undefined}
                leftSection={<IconPencil size={16} stroke={1.8} aria-hidden />}
                onClick={() => {
                  dismissMenu();
                  meta.onRenameFile(file);
                }}
              >
                Rename
              </Button>
              {file.editable ? (
                <Anchor
                  component="a"
                  href={`${file.path}?edit`}
                  role="menuitem"
                  className="menu-item"
                  aria-label={`Edit ${file.name}`}
                  onClick={(event) => {
                    dismissMenu();
                    if (event.metaKey || event.ctrlKey || event.shiftKey || event.altKey || event.button !== 0) return;
                    event.preventDefault();
                    meta.onOpenFile(file);
                  }}
                >
                  <IconEdit size={16} stroke={1.8} aria-hidden />
                  <span>Edit</span>
                </Anchor>
              ) : null}
              <Anchor
                component="a"
                href={file.kind === "directory" ? `${file.path}?zip` : file.path}
                download
                role="menuitem"
                className="menu-item"
                aria-label={`Download ${file.name}`}
                onClick={() => dismissMenu()}
              >
                <IconDownload size={16} stroke={1.8} aria-hidden />
                <span>Download</span>
              </Anchor>
              <Button
                type="button"
                variant="subtle"
                role="menuitem"
                className="menu-item danger"
                aria-label={`Delete ${file.name}`}
                disabled={!meta.permissions.delete}
                aria-describedby={!meta.permissions.delete ? meta.policyHint : undefined}
                leftSection={<IconTrash size={16} stroke={1.8} aria-hidden />}
                onClick={() => {
                  dismissMenu();
                  meta.onDeleteFile(file);
                }}
              >
                Delete
              </Button>
            </m.div>
          ) : null}
        </AnimatePresence>,
        document.body,
      ) : null}
    </span>
  );
}

interface FileRowProps {
  row: Row<XwingFile>;
  index: number;
  meta: FileTableMeta;
  style?: React.CSSProperties;
  virtual?: boolean;
}

function FileRow({ row, index, meta, style, virtual = false }: FileRowProps): React.JSX.Element {
  const file = row.original;
  const selected = meta.selected.has(file.path);
  const arriving = meta.arrivingNames.has(file.name);

  // A pointer event belongs to the row itself only if it did not come from the
  // row's actions — and the menu is portalled to the body, so `closest` on the
  // row cannot find it; the menu's own id can.
  const fromActions = (event: React.SyntheticEvent): boolean => {
    const target = event.target as Element;
    return !!target.closest(".row-actions") || !!target.closest("#row-actions-menu");
  };

  return (
    <div
      className={`file-row${selected ? " selected" : ""}${meta.actionsPath === file.path ? " actions-open" : ""}${meta.loading ? " loading" : ""}${arriving ? " arriving" : ""}${virtual ? " virtual" : ""}`}
      role="row"
      aria-rowindex={index + 2}
      aria-label={`${file.name}, ${file.kind}`}
      aria-selected={selected}
      data-path={file.path}
      tabIndex={meta.tabStopPath === file.path ? 0 : -1}
      style={style}
      onFocus={() => meta.onFocusRow(file.path)}
      onMouseDown={(event) => {
        if (event.shiftKey && !fromActions(event)) event.preventDefault();
      }}
      onDragStart={(event) => event.preventDefault()}
      onClick={(event) => {
        if (fromActions(event)) return;
        window.getSelection()?.removeAllRanges();
        meta.onToggleFile(file, index, { range: event.shiftKey, additive: event.metaKey || event.ctrlKey });
        event.currentTarget.focus();
      }}
      onDoubleClick={(event) => {
        if (!fromActions(event)) meta.onOpenFile(file);
      }}
      onContextMenu={(event) => {
        event.preventDefault();
        if ((event.target as Element).closest("#row-actions-menu")) return;
        if (!selected) meta.onToggleFile(file, index, { range: false, additive: false });
        meta.onOpenActionsAt(file, { x: event.clientX, y: event.clientY });
      }}
      onKeyDown={(event) => {
        // While a dialog is open it owns the keyboard, even in the brief
        // window before its autofocus lands and focus still sits on this
        // row's trigger: an Escape meant for the dialog must not clear the
        // selection the row handler would otherwise clear.
        if (meta.dialogOpen) return;
        const rowOwnsKey = event.target === event.currentTarget;
        const menuKey = event.key === "ContextMenu" || (event.shiftKey && event.key === "F10");
        if (!rowOwnsKey && !menuKey && event.key !== "Delete" && event.key !== "Escape") return;
        if (event.repeat && ROW_ACTION_KEYS[event.key]) {
          event.preventDefault();
          return;
        }
        if (event.key === " ") {
          event.preventDefault();
          meta.onToggleFile(file, index, { range: event.shiftKey, additive: !event.shiftKey });
        } else if (menuKey) {
          event.preventDefault();
          meta.onOpenActions(file);
        } else if (event.key === "Enter") {
          event.preventDefault();
          meta.onOpenFile(file);
        } else if (event.key === "Delete") {
          event.preventDefault();
          if ((event.target as Element).closest("#row-actions-menu")) meta.dismissActions(file);
          meta.onDeleteKeyFile(file);
        } else if (event.key === "F2") {
          event.preventDefault();
          meta.onRenameFile(file);
        } else if (event.key === "Escape") {
          event.preventDefault();
          meta.onClearSelection();
        } else {
          const direction = ROW_MOVE_KEYS[event.key];
          if (direction) {
            event.preventDefault();
            meta.onMoveFocus(index, direction);
          }
        }
      }}
    >
      {row.getVisibleCells().map((cell) => (
        <React.Fragment key={cell.id}>
          {flexRender(cell.column.columnDef.cell, cell.getContext())}
        </React.Fragment>
      ))}
    </div>
  );
}

const columnHelper = createColumnHelper<XwingFile>();

function createFileColumns(): ColumnDef<XwingFile>[] {
  return [
    columnHelper.display({
      id: "select",
      enableSorting: false,
      cell: ({ row, table }) => {
        // The only table built from these columns always supplies its meta.
        const meta = table.options.meta!.fileTable!;
        const file = row.original;
        const isSelected = meta.selected.has(file.path);
        return (
          <label className="row-check" role="cell">
            <Checkbox
              aria-label={`${isSelected ? "Deselect" : "Select"} ${file.name}`}
              checked={isSelected}
              onChange={() => undefined}
              onClick={(event) => {
                event.stopPropagation();
                meta.onToggleFile(file, row.index, {
                  range: event.shiftKey,
                  additive: event.metaKey || event.ctrlKey || !event.shiftKey,
                });
                if (event.detail > 0) event.currentTarget.closest<HTMLElement>(".file-row")?.focus();
              }}
            />
          </label>
        );
      },
    }),
    columnHelper.display({
      id: "icon",
      enableSorting: false,
      cell: ({ row }) => (
        <span className="file-icon-cell" role="cell">
          <FileIcon file={row.original} />
        </span>
      ),
    }),
    columnHelper.display({
      id: "name",
      enableSorting: false,
      cell: ({ row }) => {
        const file = row.original;
        return (
          <span className={`filename${file.kind === "directory" ? " directory" : ""}`} role="cell" title={file.name}>
            {file.name}
            {file.kind === "directory" ? "/" : ""}
          </span>
        );
      },
    }),
    columnHelper.display({
      id: "size",
      enableSorting: false,
      cell: ({ row }) => (
        <span className="cell" role="cell">
          {row.original.size === null ? "—" : formatBytes(row.original.size)}
        </span>
      ),
    }),
    columnHelper.display({
      id: "modified",
      enableSorting: false,
      cell: ({ row }) => (
        <span className="cell date" role="cell">
          {row.original.modified ? formatDate(row.original.modified) : "—"}
        </span>
      ),
    }),
    columnHelper.display({
      id: "actions",
      enableSorting: false,
      cell: ({ row, table }) => {
        const meta = table.options.meta!.fileTable!;
        const anchor = meta.actionsPath === row.original.path ? meta.actionsAnchor : null;
        return <RowActionsCell file={row.original} meta={meta} anchor={anchor} />;
      },
    }),
  ];
}

export interface FileTableProps {
  files: XwingFile[];
  directoryPath: string;
  selected: Set<string>;
  sort: SortEntry[];
  onSort: (key: SortKey) => void;
  onToggleAll: () => void;
  onToggleFile: (file: XwingFile, index: number, gesture: SelectionGesture) => void;
  onOpenFile: (file: XwingFile) => void;
  onRenameFile: (file: XwingFile) => void;
  onDeleteFile: (file: XwingFile) => void;
  onDeleteKeyFile: (file: XwingFile) => void;
  onClearSelection: () => void;
  permissions: Permissions;
  policyHint: string | undefined;
  loading: boolean;
  error: FailureNotice | null;
  onRetry: () => void;
  query: string;
  onClearQuery: () => void;
  onUploadFiles: () => void;
  arrivingNames: Set<string>;
  rovingPath: string | null;
  onFocusRow: (path: string) => void;
  actionsPath: string | null;
  actionsAnchor: { x: number; y: number } | null;
  onToggleActions: (file: XwingFile) => void;
  onOpenActions: (file: XwingFile) => void;
  onOpenActionsAt: (file: XwingFile, point: { x: number; y: number }) => void;
  onCloseActions: (file: XwingFile) => void;
  dialogOpen: boolean;
  listLeaving: boolean;
  /** Hands the parent a way to focus a row the virtual window has not mounted. */
  registerFocusTarget: (handler: (target: PendingFocusTarget) => boolean) => void;
}

/**
 * The listing itself: a TanStack Table row model over the already-sorted
 * files (multi-column priority ordering stays in `sort.ts`), virtualized
 * with TanStack Virtual once a listing is long enough to matter — and only
 * when the scroll container has a measurable height, so short folders and
 * headless renders always show every row.
 */
export function FileTable(props: FileTableProps): React.JSX.Element {
  const {
    files,
    directoryPath,
    selected,
    sort,
    onSort,
    onToggleAll,
    onToggleFile,
    onOpenFile,
    onRenameFile,
    onDeleteFile,
    onDeleteKeyFile,
    onClearSelection,
    permissions,
    policyHint,
    loading,
    error,
    onRetry,
    query,
    onClearQuery,
    onUploadFiles,
    arrivingNames,
    rovingPath,
    onFocusRow,
    actionsPath,
    actionsAnchor,
    onToggleActions,
    onOpenActions,
    onOpenActionsAt,
    onCloseActions,
    dialogOpen,
    listLeaving,
    registerFocusTarget,
  } = props;

  const reduced = prefersReducedMotion();
  // The listing animates in when the folder changes, but not on first paint,
  // where the page's own entrance is already running.
  const listEntrance = useRef(true);
  useEffect(() => {
    listEntrance.current = false;
  }, []);
  const [scrollEl, setScrollEl] = useState<HTMLDivElement | null>(null);
  const scrollElRef = useRef<HTMLDivElement | null>(null);
  const [viewportHeight, setViewportHeight] = useState(0);
  const viewportHeightRef = useRef(0);
  const virtualizerRef = useRef<Virtualizer<HTMLDivElement, Element> | null>(null);
  const actionsDismissers = useRef(new Map<string, () => void>());

  useEffect(() => {
    if (!scrollEl) return;
    const measure = (): void => {
      const height = scrollEl.clientHeight || 0;
      viewportHeightRef.current = height;
      setViewportHeight(height);
    };
    measure();
    window.addEventListener("resize", measure);
    const observer = typeof ResizeObserver !== "undefined" ? new ResizeObserver(measure) : undefined;
    observer?.observe(scrollEl);
    return () => {
      window.removeEventListener("resize", measure);
      observer?.disconnect();
    };
  }, [scrollEl]);

  const virtualEnabled = files.length >= VIRTUAL_MIN_ROWS && viewportHeight > 0;

  const virtualizer = useVirtualizer({
    count: files.length,
    getScrollElement: () => scrollElRef.current,
    estimateSize: () => ROW_HEIGHT,
    enabled: virtualEnabled,
    overscan: 8,
  });
  virtualizerRef.current = virtualizer;

  // The tab stop must land on a mounted row: when virtualization has
  // scrolled the saved anchor out of the window, the first visible row
  // takes the stop until focus (and the anchor) come back.
  const virtualItems = virtualizer.getVirtualItems();
  const firstVirtualPath = virtualItems[0] ? files[virtualItems[0].index]?.path : undefined;
  const anchorPath = rovingPath
    && files.some((file) => file.path === rovingPath)
    && (!virtualEnabled || virtualItems.some((item) => files[item.index]?.path === rovingPath))
    ? rovingPath
    : firstVirtualPath ?? files[0]?.path ?? null;

  const focusRowAt = (index: number): boolean => {
    // Callers only move within a non-empty listing, clamped to its bounds.
    const target = files[index]!;
    const el = [...document.querySelectorAll<HTMLElement>(".file-row")].find((row) => row.dataset.path === target.path);
    if (!el) return false;
    el.focus();
    return true;
  };

  const scrollAndFocusRow = (index: number): void => {
    const enabled = files.length >= VIRTUAL_MIN_ROWS && viewportHeightRef.current > 0;
    if (enabled) {
      virtualizerRef.current!.scrollToIndex(index, { align: "auto" });
      window.requestAnimationFrame(() => {
        // Retry only while the handoff has not landed: a second frame after
        // a successful focus would steal focus back from wherever the user
        // has since tabbed.
        if (!focusRowAt(index)) {
          window.requestAnimationFrame(() => focusRowAt(index));
        }
      });
      return;
    }
    focusRowAt(index);
  };

  const onMoveFocus = (fromIndex: number, direction: MoveDirection): void => {
    const targetIndex = direction === "first"
      ? 0
      : direction === "last"
        ? files.length - 1
        : Math.min(Math.max(fromIndex + (direction === "next" ? 1 : -1), 0), files.length - 1);
    scrollAndFocusRow(targetIndex);
  };

  // A queued focus target the DOM lookup missed is a row the virtual window
  // has not mounted: resolve it in the sorted rows, scroll it into the
  // window, and focus it once mounted. Absent rows report false so the
  // caller keeps its container fallback.
  const focusPendingTarget = (target: PendingFocusTarget): boolean => {
    const index = target.kind === "name"
      ? files.findIndex((file) => file.name === target.name)
      : files.findIndex((file) => file.path === target.path);
    if (index < 0) return false;
    // An error panel can replace the rows entirely; with nothing rendered
    // there is no handoff to make, so report false and let the caller's
    // container fallback run.
    if (!document.querySelector(".file-row")) return false;
    scrollAndFocusRow(index);
    return true;
  };

  useLayoutEffect(() => {
    registerFocusTarget(focusPendingTarget);
  });

  const meta: FileTableMeta = {
    selected,
    permissions,
    policyHint,
    onToggleFile,
    onOpenFile,
    onRenameFile,
    onDeleteFile,
    onDeleteKeyFile,
    onClearSelection,
    arrivingNames,
    loading,
    actionsPath,
    onToggleActions,
    onOpenActions,
    onOpenActionsAt,
    onCloseActions,
    registerActionsDismiss: (path, dismiss) => {
      if (dismiss) actionsDismissers.current.set(path, dismiss);
      else actionsDismissers.current.delete(path);
    },
    dismissActions: (file) => {
      // Every rendered row's actions cell registers its dismisser on mount.
      actionsDismissers.current.get(file.path)!();
    },
    tabStopPath: anchorPath,
    onFocusRow,
    onMoveFocus,
    actionsAnchor,
    dialogOpen,
  };

  const columns = useMemo(() => createFileColumns(), []);
  const table = useReactTable({
    data: files,
    columns,
    getCoreRowModel: getCoreRowModel(),
    getRowId: (file) => file.path,
    meta: { fileTable: meta },
  });

  const rows = table.getRowModel().rows;
  const allSelected = files.length > 0 && selected.size === files.length;
  const someSelected = selected.size > 0 && selected.size < files.length;

  const emptyStateHint = permissions.write
    ? "Upload files or create a folder to get started."
    : permissions.delete
      ? "You don't have permission to add files here."
      : "You have read-only access here.";

  const headerRow = table.getHeaderGroups()[0];

  return (
    <div
      ref={(element) => {
        scrollElRef.current = element;
        setScrollEl(element);
      }}
      className="file-table"
      role="table"
      aria-label="Files"
      aria-rowcount={files.length + 1}
      aria-describedby={policyHint}
    >
      <div className="table-head" role="rowgroup">
        <span role="row" style={{ display: "contents" }}>
          {headerRow?.headers.map((header) => {
            const id = header.column.id;
            if (id === "select") {
              return (
                <label key={id} className="select-all" role="columnheader">
                  <Checkbox
                    aria-label={allSelected ? "Deselect all" : "Select all"}
                    checked={allSelected}
                    indeterminate={someSelected}
                    onChange={() => undefined}
                    onClick={(event) => {
                      event.stopPropagation();
                      onToggleAll();
                    }}
                  />
                </label>
              );
            }
            if (id === "icon") {
              return <span key={id} className="type-head" role="columnheader" aria-label="Type" />;
            }
            if (id === "actions") {
              return <span key={id} className="actions-head" role="columnheader" aria-label="Actions" />;
            }
            const key = id as SortKey;
            const index = sort.findIndex((entry) => entry.key === key);
            const entry = sort[index];
            const active = entry !== undefined;
            const label = key === "modified" ? "Modified" : key[0]!.toUpperCase() + key.slice(1);
            let direction: "none" | "ascending" | "descending" = "none";
            if (entry) direction = entry.direction === "asc" ? "ascending" : "descending";
            let ariaLabel = `${label}, not sorted`;
            if (entry) {
              ariaLabel = `${label}, ${entry.direction === "asc" ? "ascending" : "descending"}, priority ${index + 1}`;
            }
            return (
              <span
                key={id}
                className={`sort-cell${key === "modified" ? " date" : ""}`}
                role="columnheader"
                aria-sort={direction}
                style={{ height: "100%" }}
              >
                <button
                  type="button"
                  className={`sort${key === "modified" ? " date" : ""}${active ? " active" : ""}`}
                  aria-label={ariaLabel}
                  onClick={() => onSort(key)}
                >
                  {label}
                  {active ? (
                    <span>
                      {entry.direction === "asc" ? "▲" : "▼"}
                      {sort.length > 1 ? index + 1 : ""}
                    </span>
                  ) : null}
                </button>
              </span>
            );
          })}
        </span>
      </div>
      <m.div
        id="file-list"
        key={directoryPath}
        className="file-list"
        role="rowgroup"
        tabIndex={-1}
        initial={listEntrance.current && !reduced ? { opacity: 0, y: 6 } : false}
        animate={listLeaving ? { opacity: 0, y: -4 } : { opacity: 1, y: 0 }}
        transition={
          listLeaving
            ? { duration: presenceDuration(reduced, 0.13), ease: "easeIn" }
            : { duration: presenceDuration(reduced, 0.24), ease: EASE_OUT }
        }
      >
        {error ? (
          <div className="state-panel">
            <strong>Couldn’t open this folder</strong>
            <span>{error.message}</span>
            <ErrorDetails details={error.technical} />
            <Button variant="default" onClick={onRetry}>
              Retry
            </Button>
          </div>
        ) : files.length === 0 ? (
          <div className="state-panel empty">
            <span className="empty-icon" aria-hidden="true">
              <IconFolder size={22} stroke={1.8} />
            </span>
            <strong>{query.trim() ? "No matches" : "This folder is empty"}</strong>
            <span>{query.trim() ? `Nothing here matches “${query.trim()}”.` : emptyStateHint}</span>
            {query.trim() ? (
              <Button color="xwing" onClick={onClearQuery}>
                Clear filter
              </Button>
            ) : permissions.write ? (
              <Button
                color="xwing"
                leftSection={<IconUpload size={16} stroke={1.8} aria-hidden />}
                onClick={onUploadFiles}
              >
                Upload files
              </Button>
            ) : null}
          </div>
        ) : virtualEnabled ? (
          <>
            <div className="virtual-spacer" style={{ height: virtualizer.getTotalSize() }}>
              {virtualizer.getVirtualItems().map((virtualRow) => {
                const row = rows[virtualRow.index]!;
                return (
                  <FileRow
                    key={row.id}
                    row={row}
                    index={virtualRow.index}
                    meta={meta}
                    virtual
                    style={{ height: virtualRow.size, transform: `translateY(${virtualRow.start}px)` }}
                  />
                );
              })}
            </div>
            <div className="rail-clearance" aria-hidden="true" />
          </>
        ) : (
          <>
            {rows.map((row, index) => (
              <FileRow key={row.id} row={row} index={index} meta={meta} />
            ))}
            <div className="rail-clearance" aria-hidden="true" />
          </>
        )}
      </m.div>
    </div>
  );
}

export default FileTable;
