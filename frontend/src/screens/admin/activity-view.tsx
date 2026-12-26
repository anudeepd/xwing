import {
  ActionIcon,
  Alert,
  Box,
  Button,
  Group,
  NumberInput,
  Popover,
  Select,
  Stack,
  Text,
  TextInput,
} from "@mantine/core";
import { useForm } from "@mantine/form";
import { useMediaQuery } from "@mantine/hooks";
import { IconHistory, IconListDetails, IconRefresh, IconTrash } from "@tabler/icons-react";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import {
  ConfirmModal,
  DataTable,
  EmptyState,
  MotionPress,
  type DataTableColumn,
} from "../../components/ui";
import { adminApi, invalidateAdmin, notifyError, notifySuccess } from "./api";
import {
  activityDetails,
  activityLabel,
  ConsoleCard,
  CountBadge,
  count,
  formatTimestamp,
} from "./shared";
import type { ActivityEvent, ActivityFilters, ActivitySummary, PurgeFormValues } from "./types";
import { DEFAULT_FILTERS } from "./types";

export interface ActivityViewProps {
  events: ActivityEvent[];
  summary: ActivitySummary;
  filters: ActivityFilters;
  onApplyFilters: (next: ActivityFilters) => void;
  onResetFilters: () => void;
  onRefresh: () => void;
  error: string | null;
  onRetry: () => void;
}

function ActivityActionCell({ event }: { event: ActivityEvent }): React.JSX.Element {
  const detail = activityDetails(event);
  const failed = event.status_code >= 400;
  const label = activityLabel(event.method);
  const status = `${event.status_code} · ${event.duration_ms}ms${detail.summary ? ` · ${detail.summary}` : ""}`;
  return (
    <Group gap={6} wrap="nowrap" miw={0} w="100%">
      <Stack gap={2} miw={0} flex={1}>
        <Group gap={6} wrap="nowrap" miw={0}>
          <Box
            component="span"
            className={`xw-action-chip${failed ? " xw-action-chip--danger" : ""}`}
          >
            {label}
          </Box>
          {detail.paths.length > 1 ? (
            <Popover
              position="bottom-start"
              width={420}
              withinPortal
              styles={{ dropdown: { maxWidth: "calc(100vw - 24px)" } }}
            >
              <Popover.Target>
                <ActionIcon
                  variant="subtle"
                  color="gray"
                  size="sm"
                  aria-label={`Show ${count(detail.paths.length, "path")} for ${event.path}`}
                >
                  <IconListDetails size={14} aria-hidden />
                </ActionIcon>
              </Popover.Target>
              <Popover.Dropdown className="xw-panel-surface">
                <Stack gap={4}>
                  {detail.paths.map((path) => (
                    <Text key={path} fz={11} ff="monospace" style={{ overflowWrap: "anywhere" }}>
                      {path}
                    </Text>
                  ))}
                </Stack>
              </Popover.Dropdown>
            </Popover>
          ) : null}
        </Group>
        <Text
          fz={11}
          ff="monospace"
          c={failed ? "var(--xw-danger-text)" : "var(--xw-text-muted)"}
          truncate
        >
          {status}
        </Text>
      </Stack>
    </Group>
  );
}

function MobileActivityRow({ event }: { event: ActivityEvent }): React.JSX.Element {
  return (
    <Box className="xw-mobile-activity-row" role="listitem">
      <div className="xw-mobile-activity-top">
        <Text fz={13} fw={600} c="var(--xw-text)" truncate>
          {event.username}
        </Text>
        <Text fz={11} ff="monospace" c="var(--xw-text-muted)" className="xw-mobile-activity-time">
          {formatTimestamp(event.occurred_at)}
        </Text>
      </div>
      <div className="xw-mobile-activity-bottom">
        <ActivityActionCell event={event} />
        <Text
          fz={12}
          ff="monospace"
          c="var(--xw-text-sec)"
          className="xw-mobile-activity-path"
          title={event.path}
        >
          {event.path}
        </Text>
      </div>
    </Box>
  );
}

const ACTIVITY_COLUMNS: DataTableColumn<ActivityEvent>[] = [
  {
    id: "timestamp",
    header: "Timestamp",
    width: 176,
    hideMobile: true,
    cell: (event) => (
      <Text
        fz={11}
        ff="monospace"
        c="var(--xw-text-sec)"
        style={{ fontVariantNumeric: "tabular-nums" }}
      >
        {formatTimestamp(event.occurred_at)}
      </Text>
    ),
  },
  {
    id: "user",
    header: "User",
    width: 120,
    cell: (event) => (
      <Stack gap={1} miw={0}>
        <Text fz={13} fw={500} c="var(--xw-text)" truncate>
          {event.username}
        </Text>
        <Text
          className="xw-mobile-only"
          fz={11}
          ff="monospace"
          c="var(--xw-text-muted)"
          truncate
          style={{ fontVariantNumeric: "tabular-nums" }}
        >
          {formatTimestamp(event.occurred_at)}
        </Text>
      </Stack>
    ),
  },
  {
    id: "action",
    header: "Action",
    width: 230,
    cell: (event) => <ActivityActionCell event={event} />,
  },
  {
    id: "path",
    header: "Path",
    width: "auto",
    cell: (event) => (
      <Text
        fz={11}
        ff="monospace"
        c="var(--xw-text-sec)"
        truncate
        title={event.path}
        style={{ overflowWrap: "anywhere" }}
      >
        {event.path}
      </Text>
    ),
  },
];

export function ActivityView({
  events,
  summary,
  filters,
  onApplyFilters,
  onResetFilters,
  onRefresh,
  error,
  onRetry,
}: ActivityViewProps): React.JSX.Element {
  const queryClient = useQueryClient();
  const filterForm = useForm<ActivityFilters>({ initialValues: filters });
  const purgeForm = useForm<PurgeFormValues>({
    initialValues: { olderThanDays: 90 },
    validate: {
      olderThanDays: (value) => {
        const days = Number(value);
        return Number.isInteger(days) && days >= 1 && days <= 36500
          ? null
          : "Enter a whole number of days between 1 and 36500.";
      },
    },
  });
  const [purgeOpen, setPurgeOpen] = useState(false);
  const mobile = useMediaQuery("(max-width: 47.99em)", false);

  const purgeMutation = useMutation({
    mutationFn: (days: number) =>
      adminApi<{ deleted: number; older_than_days: number }>(
        `/api/admin/activity?older_than_days=${encodeURIComponent(String(days))}`,
        { method: "DELETE" },
      ),
    onSuccess: (result) => {
      invalidateAdmin(queryClient, "activity");
      filterForm.setValues({ ...DEFAULT_FILTERS });
      purgeForm.reset();
      onResetFilters();
      notifySuccess(`Purged ${count(result.deleted, "audit event")}.`);
    },
    onError: notifyError,
  });

  const openPurge = (): void => {
    purgeForm.setValues({ olderThanDays: 90 });
    purgeForm.clearErrors();
    setPurgeOpen(true);
  };

  const submitPurge = (): void => {
    const result = purgeForm.validate();
    if (result.hasErrors) return;
    setPurgeOpen(false);
    purgeMutation.mutate(Number(purgeForm.values.olderThanDays));
  };

  return (
    <Stack gap="sm">
      <Box
        component="form"
        id="activity-filter"
        aria-label="Activity filters"
        className="xw-filter-row"
        onSubmit={filterForm.onSubmit((values) => onApplyFilters(values))}
        noValidate
      >
        <Group align="flex-end" gap="sm" wrap="wrap" className="xw-filter-controls">
          <TextInput
            id="activity-user"
            name="username"
            label="User"
            placeholder="Filter by username"
            autoComplete="off"
            autoCapitalize="none"
            spellCheck={false}
            size="sm"
            radius="md"
            className="xw-filter-user"
            classNames={{ input: "xw-admin-input" }}
            {...filterForm.getInputProps("username")}
          />
          <TextInput
            id="activity-since"
            name="since"
            label="Since"
            type="date"
            autoComplete="off"
            size="sm"
            radius="md"
            className="xw-filter-since"
            classNames={{ input: "xw-admin-input" }}
            {...filterForm.getInputProps("since")}
          />
          <Select
            id="activity-scope"
            name="scope"
            label="Show"
            size="sm"
            radius="md"
            className="xw-filter-scope"
            classNames={{ input: "xw-admin-input" }}
            value={filterForm.values.scope}
            onChange={(value) => filterForm.setFieldValue("scope", value ?? "file")}
            data={[
              { value: "file", label: "File activity" },
              { value: "all", label: "All events" },
              { value: "admin", label: "Administration" },
            ]}
          />
          <MotionPress>
            <Button type="submit" variant="default" size="sm" h={36} className="xw-default-control">
              Apply filters
            </Button>
          </MotionPress>
          <MotionPress>
            <Button
              type="button"
              variant="default"
              size="sm"
              h={36}
              className="xw-default-control"
              leftSection={<IconRefresh size={15} stroke={1.6} aria-hidden />}
              onClick={onRefresh}
            >
              Refresh
            </Button>
          </MotionPress>
        </Group>
        {!mobile ? (
          <Group gap="sm" align="center" justify="flex-end" className="xw-filter-meta">
            <Text
              fz={12}
              ff="monospace"
              c="var(--xw-text-muted)"
              style={{ fontVariantNumeric: "tabular-nums" }}
            >
              {count(summary.event_count, "event")}
            </Text>
            <MotionPress>
              <Button
                type="button"
                variant="light"
                size="sm"
                h={36}
                className="xw-danger-soft"
                leftSection={<IconTrash size={15} stroke={1.6} aria-hidden />}
                onClick={openPurge}
              >
                Purge history
              </Button>
            </MotionPress>
          </Group>
        ) : null}
      </Box>

      {error ? (
        <Alert className="xw-danger-alert" color="red" variant="light" role="alert">
          <Group justify="space-between" align="center" gap="sm" wrap="wrap">
            <Text size="sm">{error}</Text>
            <MotionPress>
              <Button
                type="button"
                variant="default"
                size="sm"
                h={32}
                px={12}
                className="xw-default-control"
                onClick={onRetry}
              >
                Retry
              </Button>
            </MotionPress>
          </Group>
        </Alert>
      ) : null}

      <ConsoleCard className="xw-table-card xw-activity-table-card" padding={0}>
        {mobile ? (
          <Group
            justify="space-between"
            align="center"
            gap="sm"
            wrap="nowrap"
            px={14}
            py={11}
            className="xw-table-card-head"
          >
            <Group gap={8} align="center" wrap="nowrap" miw={0}>
              <Text component="h2" m={0} fz={14} fw={600} lh={1.35}>
                Audit Log
              </Text>
              <CountBadge value={summary.event_count} />
            </Group>
            <MotionPress>
              <Button
                type="button"
                variant="light"
                size="compact-sm"
                h={30}
                px={10}
                className="xw-danger-soft"
                leftSection={<IconTrash size={13.5} stroke={1.6} aria-hidden />}
                onClick={openPurge}
              >
                Purge history
              </Button>
            </MotionPress>
          </Group>
        ) : null}
        {mobile ? (
          events.length === 0 ? (
            <EmptyState
              icon={<IconHistory size={20} stroke={1.6} aria-hidden />}
              title="No activity matches filter"
            />
          ) : (
            <Box className="xw-mobile-activity" role="list" aria-label="Audit log">
              {events.map((event) => (
                <MobileActivityRow
                  key={`${event.occurred_at}-${event.username}-${event.method}-${event.path}`}
                  event={event}
                />
              ))}
            </Box>
          )
        ) : (
          <Box className="xw-admin-table">
            <DataTable<ActivityEvent>
              label="Audit log"
              columns={ACTIVITY_COLUMNS}
              data={events}
              getRowId={(event) =>
                `${event.occurred_at}-${event.username}-${event.method}-${event.path}`
              }
              virtualized={events.length > 80}
              maxHeight={430}
              headTone="panel"
              emptyState={
                <EmptyState
                  icon={<IconHistory size={20} stroke={1.6} aria-hidden />}
                  title="No activity matches filter"
                />
              }
            />
          </Box>
        )}
        <Box className="xw-table-card-foot">
          <Group className="xw-folder-summary" justify="space-between" wrap="nowrap" gap="md">
            <Text fz={12} fw={500} c="var(--xw-text-sec)">
              {count(events.length, "shown event")} · {count(summary.event_count, "total event")}
            </Text>
          </Group>
        </Box>
      </ConsoleCard>

      <ConfirmModal
        opened={purgeOpen}
        onClose={() => setPurgeOpen(false)}
        title="Purge audit history?"
        confirmLabel="Purge history"
        danger
        loading={purgeMutation.isPending}
        onConfirm={submitPurge}
      >
        <Stack gap="sm">
          <Text fz={13} c="var(--xw-text-sec)">
            Matching audit events will be permanently deleted.
          </Text>
          <NumberInput
            id="audit-retention"
            label="Older than (days)"
            description="days"
            descriptionProps={{ id: "audit-retention-unit", className: "sr-only" }}
            min={1}
            max={36500}
            allowDecimal={false}
            clampBehavior="strict"
            hideControls
            size="sm"
            radius="md"
            w={{ base: "100%", xs: 180 }}
            classNames={{ input: "xw-admin-input" }}
            {...purgeForm.getInputProps("olderThanDays")}
          />
        </Stack>
      </ConfirmModal>
    </Stack>
  );
}
