import {
  ActionIcon,
  Box,
  Button,
  Checkbox,
  Group,
  Menu,
  Stack,
  Text,
  Tooltip,
} from "@mantine/core";
import { useMediaQuery } from "@mantine/hooks";
import { IconArrowBackUp, IconDots, IconRefresh, IconTrash } from "@tabler/icons-react";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import type { RowSelectionState } from "@tanstack/react-table";
import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type MouseEvent as ReactMouseEvent,
} from "react";
import {
  ConfirmModal,
  DataTable,
  EmptyState,
  MotionPress,
  type DataTableColumn,
} from "../../components/ui";
import { formatBytes } from "../../format";
import { trackSelectionChange } from "../../selection";
import { adminApi, invalidateAdmin, notifyError, notifySuccess } from "./api";
import { ConsoleCard, count, formatTimestamp } from "./shared";
import type { TrashTransaction } from "./types";

const TRASH_COLUMNS: DataTableColumn<TrashTransaction>[] = [
  {
    id: "items",
    header: "Deleted item(s)",
    width: "auto",
    cell: (transaction) => (
      <Stack gap={2} miw={0}>
        {transaction.items.slice(0, 2).map((item, index) => (
          <Text
            key={`${item.path}-${index}`}
            fz={12}
            ff="monospace"
            c="var(--xw-text)"
            truncate
            title={item.path}
            style={{ overflowWrap: "anywhere" }}
          >
            {item.path}
          </Text>
        ))}
        {transaction.items.length > 2 ? (
          <Text fz={11} c="var(--xw-text-muted)">
            +{transaction.items.length - 2} more
          </Text>
        ) : null}
        <Text className="xw-mobile-only" fz={11} ff="monospace" c="var(--xw-text-muted)" truncate>
          {transaction.user} · {formatTimestamp(transaction.created)}
        </Text>
      </Stack>
    ),
  },
  {
    id: "deleted",
    header: "Deleted",
    width: 176,
    hideMobile: true,
    cell: (transaction) => (
      <Stack gap={1} miw={0}>
        <Text fz={12} fw={500} c="var(--xw-text)" truncate>
          {transaction.user}
        </Text>
        <Text fz={11} ff="monospace" c="var(--xw-text-muted)" truncate>
          {formatTimestamp(transaction.created)}
        </Text>
      </Stack>
    ),
  },
  {
    id: "size",
    header: "Size",
    width: 96,
    hideMobile: true,
    align: "end",
    cell: (transaction) => (
      <Text
        fz={12}
        ff="monospace"
        c="var(--xw-text-muted)"
        ta="right"
        style={{ fontVariantNumeric: "tabular-nums" }}
      >
        {formatBytes(transaction.size)}
      </Text>
    ),
  },
];

type TrashConfirmation =
  | { kind: "delete"; transaction: TrashTransaction }
  | { kind: "restore"; rows: TrashTransaction[] }
  | { kind: "empty" };

function TrashRowMenu({
  transaction,
  onRestore,
  onDelete,
  size = 28,
}: {
  transaction: TrashTransaction;
  onRestore: () => void;
  onDelete: () => void;
  size?: number;
}): React.JSX.Element {
  const triggerRef = useRef<HTMLButtonElement>(null);
  return (
    <>
      <Menu position="bottom-end" width={190} withinPortal>
        <Menu.Target>
          <ActionIcon
            ref={triggerRef}
            variant="subtle"
            color="gray"
            size={size}
            aria-label={`Actions for trash deleted by ${transaction.user}`}
          >
            <IconDots size={16} aria-hidden />
          </ActionIcon>
        </Menu.Target>
        <Menu.Dropdown>
          <Menu.Item leftSection={<IconRefresh size={14} aria-hidden />} onClick={onRestore}>
            Restore
          </Menu.Item>
          <Menu.Item
            color="red"
            className="xw-danger-item"
            leftSection={<IconTrash size={14} aria-hidden />}
            onClick={onDelete}
          >
            Delete permanently
          </Menu.Item>
        </Menu.Dropdown>
      </Menu>
      <Tooltip
        label="Trash actions"
        target={triggerRef}
        withArrow
        openDelay={400}
        closeDelay={100}
      />
    </>
  );
}

export function TrashView({
  transactions,
}: {
  transactions: TrashTransaction[];
}): React.JSX.Element {
  const queryClient = useQueryClient();
  const mobile = useMediaQuery("(max-width: 39.99em)", false);
  const [selection, setSelection] = useState<RowSelectionState>({});
  const [confirm, setConfirm] = useState<TrashConfirmation | null>(null);
  const selectionAnchor = useRef<string | null>(null);
  const selectedIds = Object.keys(selection).filter((id) => selection[id]);
  const selectedRows = transactions.filter((transaction) => selection[transaction.transaction_id]);
  const totalItems = transactions.reduce(
    (total, transaction) => total + transaction.items.length,
    0,
  );

  useEffect(() => {
    const present = new Set(transactions.map((transaction) => transaction.transaction_id));
    if (selectionAnchor.current && !present.has(selectionAnchor.current)) {
      selectionAnchor.current = null;
    }
    setSelection((current) => {
      const next = Object.fromEntries(Object.entries(current).filter(([id]) => present.has(id)));
      return Object.keys(next).length === Object.keys(current).length ? current : next;
    });
  }, [transactions]);

  const handleRowClick = useCallback(
    (transaction: TrashTransaction, event?: ReactMouseEvent<HTMLElement>): void => {
      const target = event?.target instanceof Element ? event.target : null;
      if (target?.closest("button, a, [role='menuitem']")) return;
      const id = transaction.transaction_id;
      if (event?.shiftKey) {
        const anchor = selectionAnchor.current ?? id;
        const anchorIndex = Math.max(
          transactions.findIndex((entry) => entry.transaction_id === anchor),
          0,
        );
        const clickedIndex = transactions.findIndex((entry) => entry.transaction_id === id);
        const start = Math.min(anchorIndex, clickedIndex);
        const end = Math.max(anchorIndex, clickedIndex);
        const next: RowSelectionState = {};
        for (let index = start; index <= end; index += 1) {
          next[transactions[index]!.transaction_id] = true;
        }
        selectionAnchor.current = transactions[anchorIndex]!.transaction_id;
        setSelection(next);
        return;
      }
      selectionAnchor.current = id;
      setSelection((current) => {
        const next = { ...current };
        if (next[id]) delete next[id];
        else next[id] = true;
        return next;
      });
    },
    [transactions],
  );

  const handleSelectionChange = useCallback(
    (next: RowSelectionState): void => {
      setSelection(next);
      selectionAnchor.current = trackSelectionChange(
        selection,
        next,
        selectionAnchor.current,
      ).anchor;
    },
    [selection],
  );

  const handleRowRangeSelect = useCallback((next: RowSelectionState, anchorId: string): void => {
    selectionAnchor.current = anchorId;
    setSelection(next);
  }, []);

  const restoreMutation = useMutation({
    mutationFn: (transactionId: string) =>
      adminApi<{ restored: number }>(
        `/api/admin/trash/${encodeURIComponent(transactionId)}/restore`,
        { method: "POST" },
      ),
    onSuccess: (result) => {
      invalidateAdmin(queryClient, "trash");
      notifySuccess(`${count(result.restored, "item")} restored.`);
    },
    onError: notifyError,
  });

  const deleteMutation = useMutation({
    mutationFn: (transactionId: string) =>
      adminApi<{ deleted: number }>(`/api/admin/trash/${encodeURIComponent(transactionId)}`, {
        method: "DELETE",
      }),
    onSuccess: (result) => {
      invalidateAdmin(queryClient, "trash");
      notifySuccess(`${count(result.deleted, "trash item")} permanently deleted.`);
    },
    onError: notifyError,
  });

  const restoreManyMutation = useMutation({
    mutationFn: (transactionIds: string[]) =>
      adminApi<{ restored: number }>("/api/admin/trash/restore", {
        method: "POST",
        body: JSON.stringify({ transaction_ids: transactionIds }),
      }),
    onSuccess: (result) => {
      setSelection({});
      invalidateAdmin(queryClient, "trash");
      notifySuccess(`${count(result.restored, "item")} restored.`);
    },
    onError: notifyError,
  });

  const emptyMutation = useMutation({
    mutationFn: () => adminApi<{ deleted: number }>("/api/admin/trash", { method: "DELETE" }),
    onSuccess: (result) => {
      setSelection({});
      invalidateAdmin(queryClient, "trash");
      notifySuccess(`${count(result.deleted, "trash item")} permanently deleted.`);
    },
    onError: notifyError,
  });

  const pending =
    restoreMutation.isPending ||
    deleteMutation.isPending ||
    restoreManyMutation.isPending ||
    emptyMutation.isPending;

  const confirmTitle = !confirm
    ? ""
    : confirm.kind === "delete"
      ? "Delete trash permanently?"
      : confirm.kind === "restore"
        ? `Restore ${count(confirm.rows.length, "selected transaction")}?`
        : "Empty trash permanently?";

  const confirmBody = !confirm
    ? ""
    : confirm.kind === "delete"
      ? "This trashed item cannot be restored after this action."
      : confirm.kind === "restore"
        ? `Restore ${count(
            confirm.rows.reduce((total, row) => total + row.items.length, 0),
            "deleted item",
          )} now.`
        : `Permanently delete ${count(totalItems, "trashed item")}.`;

  const confirmLabel =
    confirm?.kind === "delete"
      ? "Delete permanently"
      : confirm?.kind === "restore"
        ? "Restore selected"
        : "Empty trash";

  const runConfirm = (): void => {
    if (!confirm) return;
    if (confirm.kind === "delete") {
      deleteMutation.mutate(confirm.transaction.transaction_id);
    }
    if (confirm.kind === "restore") {
      restoreManyMutation.mutate(confirm.rows.map((transaction) => transaction.transaction_id));
    }
    if (confirm.kind === "empty") emptyMutation.mutate();
    setConfirm(null);
  };

  const columns: DataTableColumn<TrashTransaction>[] = [
    ...TRASH_COLUMNS,
    {
      id: "actions",
      header: "Actions",
      width: 140,
      align: "end",
      cell: (transaction: TrashTransaction) => (
        <Group justify="flex-end" w="100%" wrap="nowrap" gap={4}>
          <MotionPress>
            <Button
              variant="default"
              size="compact-sm"
              h={30}
              w={74}
              px={8}
              className="xw-default-control"
              aria-label={`Restore ${transaction.items[0]?.path ?? "trash item"}`}
              onClick={() => restoreMutation.mutate(transaction.transaction_id)}
            >
              Restore
            </Button>
          </MotionPress>
          <TrashRowMenu
            transaction={transaction}
            onRestore={() => restoreMutation.mutate(transaction.transaction_id)}
            onDelete={() => setConfirm({ kind: "delete", transaction })}
          />
        </Group>
      ),
    },
  ];

  return (
    <Stack gap="sm">
      <ConsoleCard className="xw-table-card xw-trash-table-card" padding={0}>
        <Group
          justify="space-between"
          align="center"
          gap="xs"
          wrap="wrap"
          px={14}
          py={12}
          className="xw-table-card-head"
        >
          <Text component="h2" m={0} fz={{ base: 14, sm: 15 }} fw={600} lh={1.35}>
            Recoverable Trash ({count(totalItems, "item")})
          </Text>
          <Group gap="xs" wrap="wrap" className="xw-trash-head-actions">
            <MotionPress>
              <Button
                size="sm"
                h={36}
                variant={selectedIds.length > 0 ? "filled" : "default"}
                color={selectedIds.length > 0 ? "violet" : undefined}
                className={selectedIds.length > 0 ? undefined : "xw-default-control"}
                leftSection={<IconArrowBackUp size={15} stroke={1.6} aria-hidden />}
                disabled={selectedIds.length === 0}
                loading={restoreManyMutation.isPending}
                onClick={() => setConfirm({ kind: "restore", rows: selectedRows })}
              >
                Restore selected{selectedIds.length > 0 ? ` (${selectedIds.length})` : ""}
              </Button>
            </MotionPress>
            <MotionPress>
              <Button
                variant="light"
                size="sm"
                h={36}
                className="xw-danger-soft"
                leftSection={<IconTrash size={15} stroke={1.6} aria-hidden />}
                disabled={transactions.length === 0}
                onClick={() => setConfirm({ kind: "empty" })}
              >
                Empty trash
              </Button>
            </MotionPress>
          </Group>
        </Group>
        {mobile ? (
          transactions.length === 0 ? (
            <EmptyState
              icon={<IconTrash size={20} stroke={1.6} aria-hidden />}
              title="Trash is empty"
            />
          ) : (
            <Box className="xw-mobile-trash-list" role="list" aria-label="Recoverable trash">
              {transactions.map((transaction) => {
                const checked = Boolean(selection[transaction.transaction_id]);
                const label = `Select trash transaction for ${transaction.items.map((item) => item.path).join(", ")}`;
                return (
                  <div
                    key={transaction.transaction_id}
                    className="xw-mobile-trash-row"
                    data-selected={checked ? "true" : undefined}
                    role="listitem"
                    onClick={(event) => handleRowClick(transaction, event)}
                  >
                    <Checkbox
                      color="var(--xw-accent)"
                      size="sm"
                      checked={checked}
                      aria-label={label}
                      onChange={() => handleRowClick(transaction)}
                      onClick={(event) => event.stopPropagation()}
                    />
                    <Stack gap={2} miw={0} flex={1}>
                      {transaction.items.slice(0, 2).map((item, index) => (
                        <Text
                          key={`${item.path}-${index}`}
                          fz={12.5}
                          ff="monospace"
                          fw={500}
                          c="var(--xw-text)"
                          truncate
                          title={item.path}
                        >
                          {item.path}
                        </Text>
                      ))}
                      {transaction.items.length > 2 ? (
                        <Text fz={11.5} c="var(--xw-text-muted)">
                          +{transaction.items.length - 2} more
                        </Text>
                      ) : null}
                      <Text fz={11.5} ff="monospace" c="var(--xw-text-muted)" truncate>
                        {transaction.user} · {formatBytes(transaction.size)} ·{" "}
                        {formatTimestamp(transaction.created)}
                      </Text>
                    </Stack>
                    <TrashRowMenu
                      transaction={transaction}
                      size={32}
                      onRestore={() => restoreMutation.mutate(transaction.transaction_id)}
                      onDelete={() => setConfirm({ kind: "delete", transaction })}
                    />
                  </div>
                );
              })}
            </Box>
          )
        ) : (
          <Box className="xw-admin-table">
            <DataTable<TrashTransaction>
              label="Recoverable trash"
              columns={columns}
              data={transactions}
              getRowId={(transaction) => transaction.transaction_id}
              enableRowSelection
              rowSelection={selection}
              onRowSelectionChange={handleSelectionChange}
              onRowRangeSelect={handleRowRangeSelect}
              selectionLabel={(transaction) =>
                `Select trash transaction for ${transaction.items.map((item) => item.path).join(", ")}`
              }
              onRowClick={handleRowClick}
              selectionAnchorId={selectionAnchor.current}
              maxHeight={420}
              headTone="panel"
              emptyState={
                <EmptyState
                  icon={<IconTrash size={20} stroke={1.6} aria-hidden />}
                  title="Trash is empty"
                />
              }
            />
          </Box>
        )}
        <Box className="xw-table-card-foot">
          <Group className="xw-folder-summary" justify="space-between" wrap="nowrap" gap="md">
            <Text fz={12} fw={500} c="var(--xw-text-sec)">
              {count(totalItems, "recoverable item")}
              {selectedIds.length > 0 ? ` · ${selectedIds.length} selected` : ""}
            </Text>
          </Group>
        </Box>
      </ConsoleCard>

      <ConfirmModal
        opened={confirm !== null}
        onClose={() => setConfirm(null)}
        title={confirmTitle}
        confirmLabel={confirmLabel}
        danger={confirm?.kind !== "restore"}
        loading={pending}
        onConfirm={runConfirm}
      >
        {confirmBody}
      </ConfirmModal>
    </Stack>
  );
}
