import React, { useMemo, useState } from "react";
import { flushSync } from "react-dom";
import { Badge, Button, Group, NativeSelect, Paper, TextInput, Title } from "@mantine/core";
import { useForm } from "@tanstack/react-form";
import { createColumnHelper, flexRender, getCoreRowModel, useReactTable } from "@tanstack/react-table";
import { formatDate } from "../../format";
import { activityDetails, activityLabel, DEFAULT_ACTIVITY_FILTERS } from "./api";
import type { ActivityEvent, ActivityFilters, ActivitySummary } from "./api";

function ActivityActionCell({ event }: { event: ActivityEvent }): React.JSX.Element {
  const detail = activityDetails(event);
  return (
    <>
      <span className="activity-action">{activityLabel(event.method)}</span>
      {detail.paths.length ? (
        <details className="activity-detail-list">
          <summary>{detail.summary}</summary>
          <ul>
            {detail.paths.map((path, index) => (
              <li key={`${path}-${index}`}>
                <code>{path}</code>
              </li>
            ))}
          </ul>
        </details>
      ) : detail.summary ? (
        <small className="activity-detail">{detail.summary}</small>
      ) : null}
    </>
  );
}

export interface ActivityViewProps {
  events: ActivityEvent[];
  summary: ActivitySummary;
  /** The filters the current events were loaded with. */
  filters: ActivityFilters;
  onFilterSubmit: (filters: ActivityFilters) => void;
  onPurge: (olderThanDays: string) => void;
  purging?: boolean;
  /** True while the rows on screen are the previous filter's payload. */
  previousData?: boolean;
}

export function ActivityView({
  events,
  summary,
  filters,
  onFilterSubmit,
  onPurge,
  purging = false,
  previousData = false,
}: ActivityViewProps): React.JSX.Element {
  const [draft, setDraft] = useState<ActivityFilters>(filters);
  const [prevFilters, setPrevFilters] = useState<ActivityFilters>(filters);

  // A purge (or any external reset) replaces the applied filters; the draft
  // follows so the bar goes back to showing the unfiltered view. Syncing
  // during render (instead of an effect) avoids an extra committed render
  // with the stale draft.
  if (filters !== prevFilters) {
    setPrevFilters(filters);
    setDraft(filters);
  }

  const [purgeError, setPurgeError] = useState<string | null>(null);
  const purgeForm = useForm({
    // Keep the raw string so "" stays "" while editing; it is parsed and
    // range-checked on submit instead of coercing "" to 0.
    defaultValues: { older_than_days: "90" },
    onSubmit: ({ value }) => {
      const trimmed = value.older_than_days.trim();
      const days = Number(trimmed);
      if (trimmed === "" || !Number.isInteger(days) || days < 1 || days > 36500) {
        // The message and the field it describes land together, so focus can
        // move to the field in the same turn the failure arrives.
        flushSync(() => setPurgeError("Enter a whole number of days between 1 and 36,500."));
        document.getElementById("audit-retention")?.focus();
        return;
      }
      setPurgeError(null);
      onPurge(String(days));
    },
  });

  const columnHelper = useMemo(() => createColumnHelper<ActivityEvent>(), []);
  const columns = useMemo(
    () => [
      columnHelper.accessor("occurred_at", {
        header: "Time",
        cell: ({ getValue }) => formatDate(getValue()),
      }),
      columnHelper.accessor("username", {
        header: "User",
        cell: ({ getValue }) => <strong>{getValue()}</strong>,
      }),
      columnHelper.display({
        id: "action",
        header: "Action",
        cell: ({ row }) => <ActivityActionCell event={row.original} />,
      }),
      columnHelper.accessor("path", {
        header: "Path",
        cell: ({ getValue, row }) => (
          <code className="activity-path" title={row.original.path}>
            {getValue()}
          </code>
        ),
      }),
      columnHelper.accessor("status_code", {
        header: "Status",
        cell: ({ getValue }) => {
          const status = getValue();
          const bad = status >= 400;
          return (
            <Badge className={`status-code ${bad ? "bad" : "good"}`} color={bad ? "red" : "teal"} variant="light">
              {status}
            </Badge>
          );
        },
      }),
    ],
    [columnHelper],
  );
  const table = useReactTable({
    data: events,
    columns,
    getCoreRowModel: getCoreRowModel(),
    getRowId: (event, index) => `${event.occurred_at}-${event.path}-${index}`,
  });

  const handleFilterSubmit = (event: React.FormEvent<HTMLFormElement>): void => {
    event.preventDefault();
    // Read the rendered fields back so the submit carries exactly what the
    // bar shows, then hand those filters up as the applied set.
    const formElement = event.currentTarget;
    const next: ActivityFilters = {
      username: formElement.querySelector<HTMLInputElement>("#activity-user")?.value ?? draft.username,
      since: formElement.querySelector<HTMLInputElement>("#activity-since")?.value ?? draft.since,
      scope: formElement.querySelector<HTMLSelectElement>("#activity-scope")?.value ?? draft.scope,
    };
    setDraft(next);
    onFilterSubmit(next);
  };

  return (
    <Paper className="admin-card" withBorder p="lg">
      <Group justify="space-between" align="flex-start" className="card-heading" mb="md">
        <div>
          <p className="eyebrow">AUDIT TRAIL</p>
          <Title order={2} size="h3">
            User activity
          </Title>
        </div>
        <Badge className="count-badge" variant="light" color="gray">
          {summary.event_count}
        </Badge>
      </Group>

      <div className="activity-tools">
        <form id="activity-filter" className="activity-filter-form" onSubmit={handleFilterSubmit}>
          <TextInput
            id="activity-user"
            name="username"
            label="User"
            placeholder="All users"
            autoComplete="off"
            spellCheck={false}
            value={draft.username}
            onChange={(event) => setDraft((current) => ({ ...current, username: event.target.value }))}
          />
          <TextInput
            id="activity-since"
            name="since"
            type="date"
            label="Since"
            autoComplete="off"
            value={draft.since}
            onChange={(event) => setDraft((current) => ({ ...current, since: event.target.value }))}
          />
          <NativeSelect
            id="activity-scope"
            name="scope"
            label="Show"
            data={[
              { value: "file", label: "File activity" },
              { value: "all", label: "All events" },
              { value: "admin", label: "Administration" },
            ]}
            value={draft.scope}
            onChange={(event) => setDraft((current) => ({ ...current, scope: event.target.value }))}
          />
          <Button type="submit" variant="default">
            Refresh
          </Button>
        </form>

        <form
          id="audit-purge-form"
          className="purge-form"
          noValidate
          onSubmit={(event) => {
            event.preventDefault();
            event.stopPropagation();
            void purgeForm.handleSubmit();
          }}
        >
          <div className="purge-copy">
            <p className="purge-title">Purge audit history</p>
            <p id="audit-purge-help" className="purge-help">
              Deletes matching events permanently. Files, users and the trash are untouched.
            </p>
          </div>
          <div className="purge-controls">
            <div>
              <purgeForm.Field name="older_than_days">
                {(field) => (
                  <>
                    <div className="input-with-unit">
                      <TextInput
                        ref={(node) => {
                          // Mantine's Input owns aria-invalid/aria-describedby from
                          // its wrapper context; the unit/error ids are the
                          // contract here, so stamp them once Mantine's props land.
                          if (!node) return;
                          node.setAttribute(
                            "aria-describedby",
                            purgeError ? "audit-retention-unit audit-retention-error" : "audit-retention-unit",
                          );
                          if (purgeError) node.setAttribute("aria-invalid", "true");
                          else node.removeAttribute("aria-invalid");
                        }}
                        id="audit-retention"
                        name="older_than_days"
                        type="number"
                        label="Older than"
                        min={1}
                        max={36500}
                        inputMode="numeric"
                        autoComplete="off"
                        value={field.state.value}
                        onChange={(event) => {
                          field.handleChange(event.target.value);
                          if (purgeError) setPurgeError(null);
                        }}
                        onBlur={field.handleBlur}
                        aria-invalid={purgeError ? "true" : undefined}
                        aria-describedby={purgeError ? "audit-retention-unit audit-retention-error" : "audit-retention-unit"}
                      />
                      <span className="unit-label" id="audit-retention-unit">
                        days
                      </span>
                    </div>
                    <p className="form-error" id="audit-retention-error" aria-live="polite" hidden={!purgeError}>
                      {purgeError ?? ""}
                    </p>
                  </>
                )}
              </purgeForm.Field>
            </div>
            <Button type="submit" color="red" loading={purging} aria-describedby="audit-purge-help">
              Purge history
            </Button>
          </div>
        </form>
      </div>

      <div className="table-wrap" data-previous-data={previousData || undefined} aria-busy={previousData || undefined}>
        <table className="activity-table admin-table">
          <thead>
            {table.getHeaderGroups().map((headerGroup) => (
              <tr key={headerGroup.id}>
                {headerGroup.headers.map((header) => (
                  <th key={header.id} scope="col">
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
                    <td key={cell.id}>{flexRender(cell.column.columnDef.cell, cell.getContext())}</td>
                  ))}
                </tr>
              ))
            ) : (
              <tr>
                <td colSpan={5} className="empty-cell">
                  No activity matches filter.
                </td>
              </tr>
            )}
          </tbody>
        </table>
      </div>
    </Paper>
  );
}

export { DEFAULT_ACTIVITY_FILTERS };
export default ActivityView;
