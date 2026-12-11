import React, { useMemo, useState } from "react";
import { Badge, Button, Checkbox, Group, Paper, Title } from "@mantine/core";
import { createColumnHelper, flexRender, getCoreRowModel, useReactTable } from "@tanstack/react-table";
import { formatBytes, formatDate } from "../../format";
import type { TrashItem, TrashTransaction } from "./api";

/** First three deleted paths, with a `+N more` tail past that. */
export function trashPathsPreview(transaction: TrashTransaction): string {
  const paths = transaction.items.map((item) => item.path);
  const shown = paths.slice(0, 3).join(", ");
  const suffix = paths.length > 3 ? `, +${paths.length - 3} more` : "";
  return `${shown}${suffix}`;
}

function trashSelectionLabel(transaction: TrashTransaction): string {
  return `Select trash transaction for ${trashPathsPreview(transaction)}`;
}

function TrashPath({ item, first }: { item: TrashItem; first: boolean }): React.JSX.Element {
  return (
    <div className={`trash-path${first ? "" : " trash-path-not-first"}`}>
      <Badge className="trash-kind" size="xs" variant="light" color="gray">
        {item.kind}
      </Badge>
      <code>{item.path}</code>
    </div>
  );
}

export interface TrashViewProps {
  trash: TrashTransaction[];
  onRestore: (transactionId: string) => void;
  onDelete: (transactionId: string) => void;
  /** Restores the given transactions; resolves true when they were restored. */
  onRestoreSelected: (transactionIds: string[]) => Promise<boolean>;
  onEmptyTrash: () => void;
  onRefresh: () => void;
}

export function TrashView({
  trash,
  onRestore,
  onDelete,
  onRestoreSelected,
  onEmptyTrash,
  onRefresh,
}: TrashViewProps): React.JSX.Element {
  const [selectedState, setSelected] = useState<Set<string>>(() => new Set());
  // A refresh can drop transactions the selection still points at; derive the
  // pruned selection during render so the restore button never counts items
  // that are no longer here (no effect-driven extra render to prune it).
  const selected = useMemo((): Set<string> => {
    if (selectedState.size === 0) return selectedState;
    const present = new Set(trash.map((transaction) => transaction.transaction_id));
    const kept = [...selectedState].filter((id) => present.has(id));
    return kept.length === selectedState.size ? selectedState : new Set(kept);
  }, [selectedState, trash]);
  const hasTrash = trash.length > 0;
  const selectedCount = selected.size;
  const allSelected = hasTrash && trash.every((transaction) => selected.has(transaction.transaction_id));

  const toggle = (transactionId: string, checked: boolean): void => {
    setSelected((current) => {
      const next = new Set(current);
      if (checked) next.add(transactionId);
      else next.delete(transactionId);
      return next;
    });
  };

  const toggleAll = (checked: boolean): void => {
    setSelected(checked ? new Set(trash.map((transaction) => transaction.transaction_id)) : new Set());
  };

  const restoreSelected = async (): Promise<void> => {
    const submitted = [...selected];
    const restored = await onRestoreSelected(submitted);
    // Drop only the submitted IDs: boxes checked while the request was in
    // flight stay selected, and a failed or cancelled restore keeps all.
    if (restored) {
      setSelected((current) => {
        const next = new Set(current);
        for (const id of submitted) next.delete(id);
        return next;
      });
    }
  };

  const columnHelper = useMemo(() => createColumnHelper<TrashTransaction>(), []);
  const columns = useMemo(
    () => [
      columnHelper.display({
        id: "select",
        header: () => (
          <Checkbox
            id="select-all-trash"
            aria-label="Select all trash transactions"
            checked={allSelected}
            indeterminate={selectedCount > 0 && !allSelected}
            disabled={!hasTrash}
            onChange={(event) => toggleAll(event.currentTarget.checked)}
          />
        ),
        cell: ({ row }) => (
          <Checkbox
            data-select-trash={row.original.transaction_id}
            aria-label={trashSelectionLabel(row.original)}
            checked={selected.has(row.original.transaction_id)}
            onChange={(event) => toggle(row.original.transaction_id, event.currentTarget.checked)}
          />
        ),
      }),
      columnHelper.accessor("user", {
        header: "Deleted by",
        cell: ({ getValue }) => <strong>{getValue()}</strong>,
      }),
      columnHelper.display({
        id: "items",
        header: "Items",
        cell: ({ row }) => (
          <>
            {row.original.items.map((item, index) => (
              <TrashPath key={`${item.path}-${index}`} item={item} first={index === 0} />
            ))}
          </>
        ),
      }),
      columnHelper.accessor("created", {
        header: "Deleted",
        cell: ({ getValue }) => formatDate(getValue()),
      }),
      columnHelper.accessor("size", {
        header: "Size",
        cell: ({ getValue }) => formatBytes(getValue()),
      }),
      columnHelper.display({
        id: "actions",
        header: () => <span className="sr-only">Actions</span>,
        cell: ({ row }) => (
          <Group gap="xs" justify="flex-end" wrap="nowrap" className="row-actions trash-row-actions">
            <Button
              type="button"
              size="xs"
              variant="default"
              aria-label={`Restore deleted items by ${row.original.user} (${row.original.items.length}) for ${trashPathsPreview(row.original)}`}
              onClick={() => onRestore(row.original.transaction_id)}
            >
              Restore
            </Button>
            <Button
              type="button"
              size="xs"
              color="red"
              variant="light"
              aria-label={`Permanently delete items by ${row.original.user} (${row.original.items.length}) for ${trashPathsPreview(row.original)}`}
              onClick={() => onDelete(row.original.transaction_id)}
            >
              Delete permanently
            </Button>
          </Group>
        ),
      }),
    ],
    // The selection and callbacks change with every render of the parent;
    // the table re-renders on data changes either way.
    [selected, allSelected, selectedCount, hasTrash, trash, onRestore, onDelete],
  );
  const table = useReactTable({
    data: trash,
    columns,
    getCoreRowModel: getCoreRowModel(),
    getRowId: (transaction) => transaction.transaction_id,
  });

  return (
    <Paper className="admin-card" withBorder p="lg">
      <Group justify="space-between" align="flex-start" className="card-heading trash-heading" mb="md">
        <div>
          <p className="eyebrow">RECOVERY</p>
          <Title order={2} size="h3">
            Recoverable trash
          </Title>
        </div>
        <Group gap="sm" className="trash-card-actions">
          <Button
            type="button"
            color="xwing"
            id="restore-selected-trash"
            disabled={selectedCount === 0}
            onClick={() => void restoreSelected()}
          >
            Restore selected{selectedCount ? ` (${selectedCount})` : ""}
          </Button>
          <Button type="button" color="red" variant="light" id="empty-trash" disabled={!hasTrash} onClick={onEmptyTrash}>
            Empty trash
          </Button>
          <Button type="button" variant="default" onClick={onRefresh}>
            Refresh
          </Button>
        </Group>
      </Group>
      <p className="field-help trash-help">
        Select deleted transactions to restore in bulk. Deleted items stay here until restored or permanently removed.
      </p>
      <div className="table-wrap">
        <table className="trash-table admin-table">
          <thead>
            {table.getHeaderGroups().map((headerGroup) => (
              <tr key={headerGroup.id}>
                {headerGroup.headers.map((header) => (
                  <th key={header.id} scope="col" className={header.column.id === "select" ? "trash-select-cell" : undefined}>
                    {flexRender(header.column.columnDef.header, header.getContext())}
                  </th>
                ))}
              </tr>
            ))}
          </thead>
          <tbody>
            {table.getRowModel().rows.length ? (
              table.getRowModel().rows.map((row) => (
                <tr key={row.id}>
                  {row.getVisibleCells().map((cell) => (
                    <td key={cell.id} className={cell.column.id === "select" ? "trash-select-cell" : undefined}>
                      {flexRender(cell.column.columnDef.cell, cell.getContext())}
                    </td>
                  ))}
                </tr>
              ))
            ) : (
              <tr>
                <td colSpan={6} className="empty-cell">
                  Trash is empty. Deleted items stay recoverable here until restored or purged.
                </td>
              </tr>
            )}
          </tbody>
        </table>
      </div>
    </Paper>
  );
}

export default TrashView;
