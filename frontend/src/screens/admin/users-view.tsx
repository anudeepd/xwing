import {
  ActionIcon,
  Box,
  Button,
  Checkbox,
  Group,
  Menu,
  Stack,
  Text,
  TextInput,
  Tooltip,
} from "@mantine/core";
import { useForm } from "@mantine/form";
import { useMediaQuery } from "@mantine/hooks";
import { IconDots, IconPencil, IconTrash, IconUsers } from "@tabler/icons-react";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { useRef, useState, type FormEvent } from "react";
import { ConfirmModal, DataTable, EmptyState, MotionPress } from "../../components/ui";
import { adminApi, errorMessage, invalidateAdmin, notifyError, notifySuccess } from "./api";
import { ConsoleCard, CountBadge, PermissionBadges, usernameError } from "./shared";
import type { PermissionSet, UserFormValues, UserRecord } from "./types";
import { EMPTY_PERMISSIONS, PERMISSIONS } from "./types";

function UserRowMenu({
  username,
  onEdit,
  onRemove,
}: {
  username: string;
  onEdit: () => void;
  onRemove: () => void;
}): React.JSX.Element {
  const triggerRef = useRef<HTMLButtonElement>(null);
  return (
    <>
      <Menu position="bottom-end" width={160} withinPortal>
        <Menu.Target>
          <ActionIcon
            ref={triggerRef}
            variant="subtle"
            color="gray"
            size={32}
            aria-label={`User actions for ${username}`}
          >
            <IconDots size={16} stroke={1.6} aria-hidden />
          </ActionIcon>
        </Menu.Target>
        <Menu.Dropdown>
          <Menu.Item
            leftSection={<IconPencil size={14} stroke={1.6} aria-hidden />}
            onClick={onEdit}
          >
            Edit
          </Menu.Item>
          <Menu.Item
            color="red"
            className="xw-danger-item"
            leftSection={<IconTrash size={14} stroke={1.6} aria-hidden />}
            onClick={onRemove}
          >
            Remove
          </Menu.Item>
        </Menu.Dropdown>
      </Menu>
      <Tooltip
        label="User actions"
        target={triggerRef}
        withArrow
        openDelay={400}
        closeDelay={100}
      />
    </>
  );
}

export function UsersView({
  users,
  defaultPermissions,
}: {
  users: UserRecord[];
  defaultPermissions: PermissionSet | null;
}): React.JSX.Element {
  const queryClient = useQueryClient();
  const mobile = useMediaQuery("(max-width: 39.99em)", false);
  const [editing, setEditing] = useState<string | null>(null);
  const [removeTarget, setRemoveTarget] = useState<string | null>(null);
  const [serverError, setServerError] = useState<string | null>(null);
  const usernameRef = useRef<HTMLInputElement>(null);
  const editSession = useRef(0);

  const initialPermissions = (): PermissionSet => ({
    ...(defaultPermissions ?? EMPTY_PERMISSIONS),
  });

  const form = useForm<UserFormValues>({
    initialValues: {
      username: "",
      originalUsername: null,
      permissions: initialPermissions(),
    },
    validate: {
      username: (value) => usernameError(value),
    },
    clearInputErrorOnChange: true,
  });

  const usernameProps = form.getInputProps("username", { withError: false });
  const errorText = form.errors.username || serverError;

  const handleSubmit = (event: FormEvent<HTMLFormElement>): void => {
    event.preventDefault();
    const validation = form.validate();
    if (validation.hasErrors) {
      usernameRef.current?.focus();
      return;
    }
    saveMutation.mutate({ values: form.values, session: editSession.current });
  };

  const saveMutation = useMutation({
    mutationFn: ({ values }: { values: UserFormValues; session: number }) =>
      adminApi<{ restart_required: boolean }>("/api/admin/users", {
        method: "POST",
        body: JSON.stringify({
          username: values.username,
          original_username: values.originalUsername,
          permissions: values.permissions,
        }),
      }),
    onSuccess: (result, { values, session }) => {
      invalidateAdmin(queryClient, "users");
      notifySuccess(
        result.restart_required
          ? `Saved ${values.username}. Restart X-wing to apply LDAP access changes.`
          : `Saved ${values.username}. Access updated live.`,
      );
      // Mantine replaces the form values object on edits; identity detects a newer draft.
      if (form.getValues() === values) {
        clearForm();
        return;
      }
      if (editSession.current === session && values.originalUsername !== null) {
        form.setFieldValue("originalUsername", values.username);
        setEditing(values.username);
      }
    },
    onError: (error) => {
      setServerError(errorMessage(error));
    },
  });

  const deleteMutation = useMutation({
    mutationFn: (username: string) =>
      adminApi<{ restart_required: boolean }>(`/api/admin/users/${encodeURIComponent(username)}`, {
        method: "DELETE",
      }),
    onSuccess: (result, username) => {
      invalidateAdmin(queryClient, "users");
      notifySuccess(
        result.restart_required
          ? `Deleted ${username}. Restart X-wing to apply LDAP access changes.`
          : `Deleted ${username}. Access updated live.`,
      );
      if (editing === username) clearForm();
    },
    onError: notifyError,
  });

  function clearForm(): void {
    editSession.current += 1;
    setEditing(null);
    setServerError(null);
    form.setValues({
      username: "",
      originalUsername: null,
      permissions: initialPermissions(),
    });
    form.clearErrors();
  }

  const openEdit = (user: UserRecord): void => {
    editSession.current += 1;
    setEditing(user.username);
    setServerError(null);
    form.setValues({
      username: user.username,
      originalUsername: user.username,
      permissions: { ...user.permissions },
    });
    form.clearErrors();
  };

  const setPermissions = (next: PermissionSet): void => {
    form.setFieldValue("permissions", next);
  };

  const columns = [
    {
      id: "username",
      header: "Username",
      width: "auto" as const,
      cell: (user: UserRecord) => (
        <Stack gap={4} miw={0}>
          <Text fz={13} fw={600} c="var(--xw-text)" truncate>
            {user.username}
          </Text>
          <Box className="xw-mobile-only">
            <PermissionBadges permissions={user.permissions} wrap />
          </Box>
        </Stack>
      ),
    },
    {
      id: "permissions",
      header: "Permissions",
      width: 264,
      hideMobile: true,
      cell: (user: UserRecord) => <PermissionBadges permissions={user.permissions} />,
    },
    {
      id: "actions",
      header: "Actions",
      width: 168,
      align: "end" as const,
      cell: (user: UserRecord) => (
        <Group gap={6} wrap="nowrap" justify="flex-end" w="100%">
          <Button
            variant="default"
            size="compact-sm"
            h={30}
            w={56}
            px={8}
            className="xw-default-control"
            aria-label={`Edit ${user.username}`}
            onClick={() => openEdit(user)}
          >
            Edit
          </Button>
          <Button
            variant="light"
            size="compact-sm"
            h={30}
            w={82}
            px={8}
            className="xw-danger-soft"
            aria-label={`Remove ${user.username}`}
            onClick={() => setRemoveTarget(user.username)}
          >
            Remove
          </Button>
        </Group>
      ),
    },
  ];

  return (
    <div className="xw-users-split">
      <ConsoleCard className="xw-table-card xw-users-table-card" padding={0}>
        <Group
          justify="space-between"
          align="center"
          gap="sm"
          wrap="nowrap"
          px={14}
          py={11}
          className="xw-table-card-head"
        >
          <Text component="h2" m={0} fz={{ base: 14, sm: 15 }} fw={600} lh={1.35}>
            Directory (users.yaml)
          </Text>
          <CountBadge value={users.length} />
        </Group>
        {mobile ? (
          users.length === 0 ? (
            <EmptyState
              icon={<IconUsers size={20} stroke={1.6} aria-hidden />}
              title="No users configured"
            />
          ) : (
            <Box className="xw-mobile-user-list" role="list" aria-label="Configured users">
              {users.map((user) => (
                <div key={user.username} className="xw-mobile-user-row" role="listitem">
                  <Stack gap={5} miw={0} flex={1}>
                    <Text fz={13.5} fw={600} c="var(--xw-text)" truncate>
                      {user.username}
                    </Text>
                    <PermissionBadges permissions={user.permissions} wrap />
                  </Stack>
                  <UserRowMenu
                    username={user.username}
                    onEdit={() => openEdit(user)}
                    onRemove={() => setRemoveTarget(user.username)}
                  />
                </div>
              ))}
            </Box>
          )
        ) : (
          <Box className="xw-admin-table">
            <DataTable<UserRecord>
              label="Configured users"
              data={users}
              columns={columns}
              getRowId={(user) => user.username}
              maxHeight={340}
              headTone="panel"
              emptyState={
                <EmptyState
                  icon={<IconUsers size={20} stroke={1.6} aria-hidden />}
                  title="No users configured"
                />
              }
            />
          </Box>
        )}
        {defaultPermissions ? (
          <Group
            gap="sm"
            px={16}
            py={12}
            wrap="nowrap"
            align="center"
            className="xw-table-card-foot"
          >
            <Text fz={12} fw={500} c="var(--xw-text-sec)">
              Default for unlisted users
            </Text>
            <PermissionBadges permissions={defaultPermissions} />
          </Group>
        ) : null}
      </ConsoleCard>

      <ConsoleCard className="xw-user-form-card">
        <form
          id="user-form"
          onSubmit={handleSubmit}
          noValidate
          aria-label={editing ? `Edit user: ${editing}` : "Add user"}
        >
          <Stack gap="sm">
            <Text component="h2" m={0} fz={{ base: 14, sm: 15 }} fw={600} lh={1.35}>
              {editing ? `Edit user: ${editing}` : "Add user"}
            </Text>
            <TextInput
              ref={usernameRef}
              id="username"
              name="username"
              label="Username"
              required
              maxLength={128}
              autoComplete="off"
              autoCapitalize="none"
              spellCheck={false}
              radius="md"
              classNames={{ input: "xw-admin-input" }}
              {...usernameProps}
              error={errorText || undefined}
              errorProps={{ id: "user-form-error", role: "alert", "aria-live": "polite" }}
              onChange={(event) => {
                setServerError(null);
                form.clearFieldError("username");
                usernameProps.onChange?.(event);
              }}
            />
            <Checkbox.Group
              label="Permissions"
              value={PERMISSIONS.filter((p) => form.values.permissions[p.key]).map((p) => p.key)}
              onChange={(values) =>
                setPermissions({
                  read: values.includes("read"),
                  write: values.includes("write"),
                  delete: values.includes("delete"),
                } as PermissionSet)
              }
            >
              <Group gap="md" mt={4} wrap="wrap">
                {PERMISSIONS.map((permission) => (
                  <Checkbox
                    key={permission.key}
                    value={permission.key}
                    label={permission.label}
                    color="violet.6"
                    size="sm"
                  />
                ))}
              </Group>
            </Checkbox.Group>
            <Group gap="xs" mt={2} className="xw-user-form-actions">
              <MotionPress>
                <Button type="submit" size="sm" h={36} px={16} loading={saveMutation.isPending}>
                  Save user
                </Button>
              </MotionPress>
              <MotionPress>
                <Button
                  type="button"
                  variant="default"
                  size="sm"
                  h={36}
                  px={16}
                  className="xw-default-control"
                  disabled={saveMutation.isPending}
                  onClick={clearForm}
                >
                  Clear
                </Button>
              </MotionPress>
            </Group>
          </Stack>
        </form>
      </ConsoleCard>

      <ConfirmModal
        opened={removeTarget !== null}
        onClose={() => setRemoveTarget(null)}
        title={removeTarget ? `Remove ${removeTarget}?` : "Remove user?"}
        confirmLabel="Remove user"
        danger
        loading={deleteMutation.isPending}
        onConfirm={() => {
          if (removeTarget) deleteMutation.mutate(removeTarget);
          setRemoveTarget(null);
        }}
      >
        This removes {removeTarget ?? "the user"} from users.yaml permissions and revokes LDAP
        access.
      </ConfirmModal>
    </div>
  );
}
