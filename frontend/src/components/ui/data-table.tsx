import { Box, Checkbox, Table, VisuallyHidden } from "@mantine/core";
import { useVirtualizer } from "@tanstack/react-virtual";
import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type CSSProperties,
  type KeyboardEvent,
  type MouseEvent as ReactMouseEvent,
  type ReactNode,
} from "react";
import {
  rowSelectionFeature,
  tableFeatures,
  useTable,
  type DisplayColumnDef,
  type RowData,
  type RowSelectionState,
} from "@tanstack/react-table";
import { EmptyState } from "./empty-state";

const DATA_TABLE_FEATURES = tableFeatures({ rowSelectionFeature });

export interface DataTableColumn<T extends RowData> {
  id: string;
  header: ReactNode;
  cell: (row: T) => ReactNode;
  width?: number | string;
  align?: "start" | "end";
  ariaSort?: "ascending" | "descending";
  hideMobile?: boolean;
}

export interface DataTableProps<T extends RowData> {
  label: string;
  columns: DataTableColumn<T>[];
  data: T[];
  getRowId: (row: T) => string;
  enableRowSelection?: boolean;
  rowSelection?: RowSelectionState;
  onRowSelectionChange?: (selection: RowSelectionState) => void;
  selectionLabel?: (row: T) => string;
  onRowClick?: (row: T, event?: ReactMouseEvent<HTMLElement>) => void;
  onRowOpen?: (row: T) => void;
  onRowRangeSelect?: (selection: RowSelectionState, anchorId: string) => void;
  selectionAnchorId?: string | null;
  rowMenu?: (row: T) => ReactNode;
  activeRowId?: string | null;
  onActiveRowChange?: (id: string | null) => void;
  emptyState?: ReactNode;
  virtualized?: boolean;
  maxHeight?: number | string;
  headTone?: "canvas" | "panel";
}

const ROW_HEIGHT = 50;

function useVirtualRows(enabled: boolean, count: number, scrollRef: React.RefObject<HTMLDivElement | null>) {
  return useVirtualizer({
    enabled,
    count,
    getScrollElement: () => scrollRef.current,
    initialRect: { width: 0, height: 500 },
    estimateSize: () => ROW_HEIGHT,
    overscan: 8,
  });
}

export function DataTable<T extends RowData>({
  label,
  columns,
  data,
  getRowId,
  enableRowSelection = false,
  rowSelection,
  onRowSelectionChange,
  selectionLabel,
  onRowClick,
  onRowOpen,
  onRowRangeSelect,
  selectionAnchorId,
  rowMenu,
  activeRowId,
  onActiveRowChange,
  emptyState,
  virtualized = false,
  maxHeight = "none",
  headTone = "panel",
}: DataTableProps<T>): React.JSX.Element {
  const scrollRef = useRef<HTMLDivElement>(null);
  const [canScrollUp, setCanScrollUp] = useState(false);
  const [canScrollDown, setCanScrollDown] = useState(false);
  const [scrollbarWidth, setScrollbarWidth] = useState(0);
  const updateScrollCues = useCallback(() => {
    const element = scrollRef.current;
    if (!element) return;
    setCanScrollUp(element.scrollTop > 2);
    setCanScrollDown(element.scrollTop + element.clientHeight < element.scrollHeight - 2);
    setScrollbarWidth(Math.max(0, element.offsetWidth - element.clientWidth));
  }, []);
  const [internalSelection, setInternalSelection] = useState<RowSelectionState>({});
  const selection = rowSelection ?? internalSelection;
  const setSelection = useCallback(
    (updater: RowSelectionState | ((previous: RowSelectionState) => RowSelectionState)) => {
      const next = typeof updater === "function" ? updater(selection) : updater;
      if (rowSelection === undefined) setInternalSelection(next);
      onRowSelectionChange?.(next);
    },
    [onRowSelectionChange, rowSelection, selection],
  );

  const columnDefs = useMemo(
    () =>
      columns.map(
        (column): DisplayColumnDef<typeof DATA_TABLE_FEATURES, T, unknown> => ({
          id: column.id,
          header: () => column.header,
          cell: ({ row }) => column.cell(row.original),
        }),
      ),
    [columns],
  );
  const columnMeta = useMemo(
    () => new Map(columns.map((column) => [column.id, column])),
    [columns],
  );

  const table = useTable({
    features: DATA_TABLE_FEATURES,
    columns: columnDefs,
    data,
    getRowId,
    enableRowSelection,
    state: { rowSelection: selection },
    onRowSelectionChange: setSelection,
  });

  const rows = table.getRowModel().rows;
  const selectedCount = rows.filter((row) => selection[row.id]).length;
  const allSelected = rows.length > 0 && selectedCount === rows.length;
  const someSelected = selectedCount > 0 && !allSelected;

  const toggleAll = (checked: boolean) => {
    if (checked) {
      const next: RowSelectionState = {};
      for (const row of rows) next[row.id] = true;
      setSelection(next);
    } else {
      setSelection({});
    }
  };

  const toggleRow = (id: string, checked: boolean) => {
    setSelection((previous) => {
      const next: RowSelectionState = { ...previous };
      if (checked) next[id] = true;
      else delete next[id];
      return next;
    });
  };

  const virtualizer = useVirtualRows(virtualized && rows.length > 0, rows.length, scrollRef);
  const virtualItems = virtualizer.getVirtualItems();

  useEffect(() => {
    updateScrollCues();
    const element = scrollRef.current;
    if (!element || typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(updateScrollCues);
    observer.observe(element);
    const content = element.firstElementChild;
    if (content instanceof Element) observer.observe(content);
    return () => observer.disconnect();
  }, [data.length, maxHeight, updateScrollCues]);
  const paddingTop = virtualItems[0]?.start ?? 0;
  const last = virtualItems[virtualItems.length - 1];
  const paddingBottom = last ? virtualizer.getTotalSize() - last.end : 0;

  const focusRow = useCallback(
    (index: number, attempt = 0) => {
      requestAnimationFrame(() => {
        const row = scrollRef.current?.querySelector<HTMLElement>(`tr[data-row-index="${index}"]`);
        if (row) {
          row.focus();
          return;
        }
        if (attempt < 2) focusRow(index, attempt + 1);
      });
    },
    [],
  );

  const handleKeyDown = useCallback(
    (event: KeyboardEvent<HTMLDivElement>) => {
      if (event.defaultPrevented || rows.length === 0) return;
      const target = event.target instanceof HTMLElement ? event.target : null;
      const rowEl = target?.closest<HTMLElement>("tr[data-row-index]");
      if (!rowEl) return;
      const currentIndex = Number(rowEl.dataset.rowIndex);
      if (!Number.isFinite(currentIndex)) return;
      let next: number;
      switch (event.key) {
        case "ArrowDown":
          next = currentIndex + 1;
          break;
        case "ArrowUp":
          next = currentIndex - 1;
          break;
        case "Home":
          next = 0;
          break;
        case "End":
          next = rows.length - 1;
          break;
        case "PageDown":
          next = currentIndex + 8;
          break;
        case "PageUp":
          next = currentIndex - 8;
          break;
        default:
          return;
      }
      event.preventDefault();
      const clamped = Math.max(0, Math.min(rows.length - 1, next));
      const row = rows[clamped];
      if (!row) return;
      if (event.shiftKey && enableRowSelection) {
        const anchorIndex = selectionAnchorId
          ? rows.findIndex((entry) => entry.id === selectionAnchorId)
          : -1;
        const start = anchorIndex >= 0 ? anchorIndex : currentIndex;
        const first = Math.min(start, clamped);
        const last = Math.max(start, clamped);
        const nextSelection: RowSelectionState = {};
        for (let index = first; index <= last; index += 1) {
          const entry = rows[index];
          if (entry) nextSelection[entry.id] = true;
        }
        const anchorId = rows[start]?.id ?? row.id;
        if (onRowRangeSelect) onRowRangeSelect(nextSelection, anchorId);
        else setSelection(nextSelection);
      }
      if (virtualized) virtualizer.scrollToIndex(clamped, { align: "auto" });
      if (row.id !== activeRowId) onActiveRowChange?.(row.id);
      focusRow(clamped);
    },
    [
      activeRowId,
      enableRowSelection,
      focusRow,
      onActiveRowChange,
      onRowRangeSelect,
      rows,
      selectionAnchorId,
      setSelection,
      virtualized,
      virtualizer,
    ],
  );

  const columnCount = columns.length + (enableRowSelection ? 1 : 0) + (rowMenu ? 1 : 0);

  const colgroup = (
    <colgroup>
      {enableRowSelection ? <col style={{ width: 44 }} /> : null}
      {columns.map((column) => (
        <col
          key={column.id}
          style={column.width !== undefined ? { width: column.width } : undefined}
        />
      ))}
      {rowMenu ? <col style={{ width: 52 }} /> : null}
    </colgroup>
  );

  const renderRow = (tableRow: (typeof rows)[number], index: number) => {
    const id = tableRow.id;
    const row = tableRow.original;
    const selected = enableRowSelection && tableRow.getIsSelected();
    const isActive = activeRowId === id;
    const cells = tableRow.getAllCellsByColumnId();
    const selectedStyle: CSSProperties = selected
      ? { background: "var(--xw-accent-tint)" }
      : {};
    return (
      <Table.Tr
        key={id}
        data-row-index={index}
        data-selectable={enableRowSelection || undefined}
        data-selected={selected || undefined}
        aria-selected={enableRowSelection ? selected : undefined}
        tabIndex={isActive || (!activeRowId && index === 0) ? 0 : -1}
        className="xw-table-row"
        style={{
          ...selectedStyle,
          userSelect: enableRowSelection ? "none" : undefined,
          boxShadow: selected ? "inset 2px 0 0 var(--xw-accent)" : undefined,
        }}
        onMouseDown={(event) => {
          if (!enableRowSelection || event.button !== 0) return;
          const target = event.target instanceof HTMLElement ? event.target : null;
          if (target?.closest("input, label, button, a, [role='menuitem']")) return;
          event.preventDefault();
          event.currentTarget.focus({ preventScroll: true });
        }}
        onClick={(event) => onRowClick?.(row, event)}
        onFocus={(event) => {
          if (event.target === event.currentTarget && id !== activeRowId) onActiveRowChange?.(id);
        }}
        onKeyDown={(event) => {
          if (event.target !== event.currentTarget) return;
          if (event.key === "Enter" && (onRowOpen || onRowClick)) {
            event.preventDefault();
            if (onRowOpen) onRowOpen(row);
            else onRowClick?.(row);
            return;
          }
          if (event.key === " " && enableRowSelection) {
            event.preventDefault();
            toggleRow(id, !selected);
          }
        }}
      >
        {enableRowSelection ? (
          <Table.Td
            w={44}
            data-selection-cell=""
            className="xw-select-cell"
            onClickCapture={(event) => {
              if (!event.shiftKey && !event.metaKey && !event.ctrlKey) return;
              event.preventDefault();
              event.stopPropagation();
              onRowClick?.(row, event);
            }}
            onClick={(event) => {
              event.stopPropagation();
              const target = event.target instanceof HTMLElement ? event.target : null;
              if (target?.closest("input, label, button, a")) return;
              toggleRow(id, !selected);
            }}
            onDoubleClick={(event) => event.stopPropagation()}
          >
            <div className="xw-cell-center">
              <Checkbox
                color="var(--xw-accent)"
                size="sm"
                aria-label={selectionLabel ? selectionLabel(row) : `Select ${id}`}
                checked={selected}
                onClick={(event) => event.stopPropagation()}
                onChange={(event) => toggleRow(id, event.currentTarget.checked)}
              />
            </div>
          </Table.Td>
        ) : null}
        {columns.map((column) => {
          const cell = cells[column.id];
          return (
            <Table.Td
              key={column.id}
              w={column.width}
              ta={column.align === "end" ? "right" : undefined}
              data-hide-mobile={column.hideMobile || undefined}
              style={selected ? { background: "var(--xw-accent-tint)" } : undefined}
            >
              {cell ? <table.FlexRender cell={cell} /> : null}
            </Table.Td>
          );
        })}
        {rowMenu ? (
          <Table.Td
            w={52}
            data-actions-cell=""
            className="xw-actions-cell"
            onClick={(event) => event.stopPropagation()}
            onDoubleClick={(event) => event.stopPropagation()}
          >
            <div className="xw-cell-center">{rowMenu(row)}</div>
          </Table.Td>
        ) : null}
      </Table.Tr>
    );
  };

  return (
    <Box className="xw-table-shell" data-scroll-top={canScrollUp || undefined}>
      <Box className="xw-table-head-bar" style={{ paddingRight: scrollbarWidth }}>
        <Table className="xw-table xw-table--head" style={{ tableLayout: "fixed", width: "100%" }}>
          {colgroup}
          <Table.Thead className="xw-table-head" data-tone={headTone}>
            {table.getHeaderGroups().map((headerGroup) => (
              <Table.Tr key={headerGroup.id}>
                {enableRowSelection ? (
                  <Table.Th w={44} scope="col" className="xw-select-cell">
                    <VisuallyHidden>Select</VisuallyHidden>
                    <div className="xw-cell-center">
                      <Checkbox
                        color="var(--xw-accent)"
                        size="sm"
                        aria-label="Select all"
                        checked={allSelected}
                        indeterminate={someSelected}
                        onChange={(event) => toggleAll(event.currentTarget.checked)}
                      />
                    </div>
                  </Table.Th>
                ) : null}
                {headerGroup.headers.map((header) => {
                  const column = columnMeta.get(header.column.id);
                  if (!column) return null;
                  return (
                    <Table.Th
                      key={header.id}
                      scope="col"
                      w={column.width}
                      ta={column.align === "end" ? "right" : undefined}
                      aria-sort={column.ariaSort}
                      data-hide-mobile={column.hideMobile || undefined}
                    >
                      {header.isPlaceholder ? null : <table.FlexRender header={header} />}
                    </Table.Th>
                  );
                })}
                {rowMenu ? (
                  <Table.Th w={52} scope="col" className="xw-actions-cell">
                    <VisuallyHidden>Actions</VisuallyHidden>
                  </Table.Th>
                ) : null}
              </Table.Tr>
            ))}
          </Table.Thead>
        </Table>
      </Box>
      <Box className="xw-table-viewport" data-scroll-bottom={canScrollDown || undefined}>
        <Box
          ref={scrollRef}
          className="xw-table-scroll"
          style={{ maxHeight, overflow: "auto" }}
          onKeyDown={handleKeyDown}
          onScroll={updateScrollCues}
        >
          <Table
            aria-label={label}
            className="xw-table xw-table--body"
            style={{ tableLayout: "fixed", width: "100%" }}
          >
            {colgroup}
            <Table.Tbody>
              {rows.length === 0 ? (
                <Table.Tr>
                  <Table.Td colSpan={columnCount} p={0} bd="none">
                    {emptyState ?? <EmptyState title="Nothing here yet" />}
                  </Table.Td>
                </Table.Tr>
              ) : virtualized ? (
                <>
                  {paddingTop > 0 ? (
                    <tr aria-hidden="true">
                      <td colSpan={columnCount} style={{ height: paddingTop, padding: 0, border: 0 }} />
                    </tr>
                  ) : null}
                  {virtualItems.map((item) => {
                    const entry = rows[item.index];
                    return entry ? renderRow(entry, item.index) : null;
                  })}
                  {paddingBottom > 0 ? (
                    <tr aria-hidden="true">
                      <td colSpan={columnCount} style={{ height: paddingBottom, padding: 0, border: 0 }} />
                    </tr>
                  ) : null}
                </>
              ) : (
                rows.map((entry, index) => renderRow(entry, index))
              )}
            </Table.Tbody>
          </Table>
        </Box>
        {canScrollDown ? (
          <div className="xw-table-scroll-cue" aria-hidden="true">
            Scroll for more ↓
          </div>
        ) : null}
      </Box>
    </Box>
  );
}

export type { DataTableColumn as DataTableColumnDef };
