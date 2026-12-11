import React, { useMemo, useState } from "react";
import { flushSync } from "react-dom";
import { Badge, Button, Checkbox, Group, Paper, TextInput, Title } from "@mantine/core";
import { useForm } from "@tanstack/react-form";
import { createColumnHelper, flexRender, getCoreRowModel, useReactTable } from "@tanstack/react-table";
import { usernameError } from "./api";
import type { PermissionSet, SaveUserPayload, UserRecord } from "./api";

const EMPTY_PERMISSIONS: PermissionSet = { read: true, write: false, delete: false };
const PERMISSIONS = ["read", "write", "delete"] as const;
const PERMISSION_LABELS: Record<(typeof PERMISSIONS)[number], string> = {
  read: "Read",
  write: "Write",
  delete: "Delete",
};
/** Each permission keeps its own tint, so a row of badges reads at a glance. */
const PERMISSION_COLORS: Record<keyof PermissionSet, string> = {
  read: "blue",
  write: "teal",
  delete: "red",
};

export function PermissionBadges({ permissions }: { permissions: PermissionSet }): React.JSX.Element {
  const granted = PERMISSIONS.filter((permission) => permissions[permission]);
  return (
    <span className="permission-badges">
      {granted.length ? (
        granted.map((permission) => (
          <Badge
            key={permission}
            className={`permission-badge ${permission}`}
            color={PERMISSION_COLORS[permission]}
            variant="light"
            radius="xl"
          >
            {permission}
          </Badge>
        ))
      ) : (
        <Badge className="permission-badge none" color="gray" variant="light" radius="xl">
          none
        </Badge>
      )}
    </span>
  );
}

export interface UsersViewProps {
  users: UserRecord[];
  defaultPermissions: PermissionSet | null;
  ldapConfigured: boolean;
  /** Saves a user; resolves to the inline field error, or null on success. */
  onSave: (payload: SaveUserPayload) => Promise<string | null>;
  saving?: boolean;
  onDelete: (username: string) => void;
}

export function UsersView({
  users,
  defaultPermissions,
  ldapConfigured,
  onSave,
  saving = false,
  onDelete,
}: UsersViewProps): React.JSX.Element {
  const [formError, setFormError] = useState<string | null>(null);
  const [originalUsername, setOriginalUsername] = useState("");
  const help = ldapConfigured
    ? "LDAPGate users are synchronized to ldap.allowed_users live; no restart required."
    : "Permissions apply to authenticated usernames listed in users.yaml.";
  const formTitle = originalUsername ? `Edit ${originalUsername}` : "Add or update user";

  const form = useForm({
    defaultValues: {
      username: "",
      read: EMPTY_PERMISSIONS.read,
      write: EMPTY_PERMISSIONS.write,
      delete: EMPTY_PERMISSIONS.delete,
    },
    onSubmit: async ({ value }) => {
      const error = await onSave({
        username: value.username,
        original_username: originalUsername || null,
        permissions: { read: value.read, write: value.write, delete: value.delete },
      });
      // The admin may have opened another user while this save was in
      // flight; a completion only applies to the draft that submitted it.
      if (form.getFieldValue("username") !== value.username) return;
      if (error) {
        // The message and the field it describes land together, so focus can
        // move to the field in the same turn the failure arrives.
        flushSync(() => setFormError(error));
        document.getElementById("username")?.focus();
        return;
      }
      setFormError(null);
      // A rename moves the tracked original along with the saved name.
      setOriginalUsername((previous) => (previous ? value.username : previous));
    },
  });

  const focusUsername = (): void => {
    document.getElementById("username")?.focus();
  };

  const editUser = (username: string): void => {
    // Only rendered rows call this, so the user is always in the list.
    const found = users.find((item) => item.username === username)!;
    form.setFieldValue("username", found.username);
    form.setFieldValue("read", found.permissions.read);
    form.setFieldValue("write", found.permissions.write);
    form.setFieldValue("delete", found.permissions.delete);
    setOriginalUsername(found.username);
    setFormError(null);
    focusUsername();
  };

  const clearUserForm = (): void => {
    form.setFieldValue("username", "");
    form.setFieldValue("read", EMPTY_PERMISSIONS.read);
    form.setFieldValue("write", EMPTY_PERMISSIONS.write);
    form.setFieldValue("delete", EMPTY_PERMISSIONS.delete);
    setOriginalUsername("");
    setFormError(null);
  };

  const handleSubmit = (event: React.FormEvent<HTMLFormElement>): void => {
    event.preventDefault();
    if (saving) return;
    // Read the rendered fields back first: the DOM is what a submit carries,
    // and syncing keeps the form state and the visible inputs in step.
    const formElement = event.currentTarget;
    const usernameField = formElement.elements.namedItem("username");
    if (!(usernameField instanceof HTMLInputElement)) return;
    const usernameInput = usernameField;
    const username = usernameInput.value;
    if (username !== form.getFieldValue("username")) form.setFieldValue("username", username);
    for (const permission of PERMISSIONS) {
      const field = formElement.querySelector<HTMLInputElement>(`input[name="user-${permission}"]`);
      const checked = field ? field.checked : false;
      if (checked !== form.getFieldValue(permission)) form.setFieldValue(permission, checked);
    }
    const invalid = usernameError(username);
    if (invalid) {
      flushSync(() => setFormError(invalid));
      usernameInput?.focus();
      return;
    }
    setFormError(null);
    void form.handleSubmit();
  };

  const columnHelper = useMemo(() => createColumnHelper<UserRecord>(), []);
  const columns = useMemo(
    () => [
      columnHelper.accessor("username", {
        header: "Username",
        cell: ({ getValue }) => <strong>{getValue()}</strong>,
      }),
      columnHelper.accessor("permissions", {
        header: "Permissions",
        cell: ({ getValue }) => <PermissionBadges permissions={getValue()} />,
      }),
      columnHelper.display({
        id: "actions",
        header: () => <span className="sr-only">Actions</span>,
        cell: ({ row }) => (
          <Group gap="xs" justify="flex-end" wrap="nowrap" className="row-actions">
            <Button
              type="button"
              size="xs"
              variant="default"
              aria-label={`Edit user ${row.original.username}`}
              onClick={() => editUser(row.original.username)}
            >
              Edit
            </Button>
            <Button
              type="button"
              size="xs"
              color="red"
              variant="light"
              aria-label={`Remove user ${row.original.username}`}
              onClick={() => onDelete(row.original.username)}
            >
              Remove
            </Button>
          </Group>
        ),
      }),
    ],
    // `editUser` reads the current form and user list; both are stable enough
    // for a table that re-renders on every data change.
    [users, onDelete],
  );
  const table = useReactTable({
    data: users,
    columns,
    getCoreRowModel: getCoreRowModel(),
    getRowId: (user) => user.username,
  });

  return (
    <div className="section-grid">
      <Paper className="admin-card" withBorder p="lg">
        <Group justify="space-between" align="flex-start" className="card-heading" mb="md">
          <div>
            <p className="eyebrow">DIRECTORY</p>
            <Title order={2} size="h3">
              Users
            </Title>
          </div>
          <Badge className="count-badge" variant="light" color="gray">
            {users.length}
          </Badge>
        </Group>
        <div className="table-wrap">
          <table className="user-table admin-table">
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
                  <td colSpan={3} className="empty-cell">
                    No explicit users configured.
                  </td>
                </tr>
              )}
            </tbody>
          </table>
        </div>
        {defaultPermissions ? (
          <div className="default-access">
            <strong>Wildcard default</strong>
            <PermissionBadges permissions={defaultPermissions} />
            <span className="default-access-note">Applies to users not listed above.</span>
          </div>
        ) : null}
      </Paper>

      <Paper className="admin-card form-card" withBorder p="lg">
        <p className="eyebrow">USER ENTRY</p>
        <Title order={2} size="h3" id="user-form-title" mb="md">
          {formTitle}
        </Title>
        <form
          id="user-form"
          noValidate
          onSubmit={handleSubmit}
          onInput={() => {
            if (formError) setFormError(null);
          }}
        >
          <input type="hidden" name="original-username" value={originalUsername} readOnly />
          <form.Field
            name="username"
            validators={{
              onSubmit: ({ value }) => usernameError(value) ?? undefined,
            }}
          >
            {(field) => (
              <TextInput
                ref={(node) => {
                  // Mantine's Input owns aria-invalid/aria-describedby from
                  // its wrapper context; the console's help/error ids are the
                  // contract here, so stamp them once Mantine's props land.
                  if (!node) return;
                  node.setAttribute(
                    "aria-describedby",
                    formError ? "user-form-help user-form-error" : "user-form-help",
                  );
                  if (formError) node.setAttribute("aria-invalid", "true");
                  else node.removeAttribute("aria-invalid");
                }}
                id="username"
                name="username"
                label="Username"
                maxLength={128}
                autoComplete="off"
                spellCheck={false}
                value={field.state.value}
                onChange={(event) => {
                  field.handleChange(event.target.value);
                  if (formError) setFormError(null);
                }}
                onBlur={field.handleBlur}
                aria-invalid={formError ? "true" : undefined}
                aria-describedby={formError ? "user-form-help user-form-error" : "user-form-help"}
              />
            )}
          </form.Field>
          <p className="field-help" id="user-form-help">
            {help}
          </p>
          <p className="form-error" id="user-form-error" aria-live="polite" hidden={!formError}>
            {formError ?? ""}
          </p>
          <div className="permission-grid" role="group" aria-label="Permissions">
            {PERMISSIONS.map((permission) => (
              <form.Field key={permission} name={permission}>
                {(field) => (
                  <Checkbox
                    name={`user-${permission}`}
                    label={PERMISSION_LABELS[permission]}
                    checked={field.state.value}
                    onChange={(event) => field.handleChange(event.currentTarget.checked)}
                    onBlur={field.handleBlur}
                  />
                )}
              </form.Field>
            ))}
          </div>
          <Group gap="sm" mt="md" className="form-actions">
            <Button type="submit" color="xwing" loading={saving}>
              Save user
            </Button>
            <Button type="button" id="clear-user" variant="default" onClick={clearUserForm}>
              Clear
            </Button>
          </Group>
        </form>
      </Paper>
    </div>
  );
}

export default UsersView;
