import { Box, Group, Paper, Text } from "@mantine/core";
import type { CSSProperties, ReactNode } from "react";
import { formatBytes } from "../../format";
import type { ActivityEvent, PermissionSet } from "./types";
import { PERMISSIONS } from "./types";

export const TABULAR_FIGURES: CSSProperties = { fontVariantNumeric: "tabular-nums" };

export function formatTimestamp(value: string): string {
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return value;
  const pad = (n: number): string => String(n).padStart(2, "0");
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())} ${pad(date.getHours())}:${pad(date.getMinutes())}:${pad(date.getSeconds())}`;
}

export function formatUptime(seconds: number): string {
  if (!Number.isFinite(seconds) || seconds <= 0) return "0m";
  const days = Math.floor(seconds / 86400);
  const hours = Math.floor((seconds % 86400) / 3600);
  const minutes = Math.floor((seconds % 3600) / 60);
  if (days > 0) return `${days}d ${hours}h`;
  if (hours > 0) return `${hours}h ${minutes}m`;
  return `${minutes}m`;
}

export function count(value: number, noun: string): string {
  return `${value} ${noun}${value === 1 ? "" : "s"}`;
}

const TONE_CLASS: Record<keyof PermissionSet, string> = {
  read: "xw-pill--success",
  write: "xw-pill--accent",
  delete: "xw-pill--danger",
};

export function PermissionPill({
  permission,
  granted,
  showCheck = false,
}: {
  permission: keyof PermissionSet;
  granted: boolean;
  showCheck?: boolean;
}): React.JSX.Element {
  const label = PERMISSIONS.find((item) => item.key === permission)?.label ?? permission;
  return (
    <span
      className={`xw-pill ${granted ? TONE_CLASS[permission] : "xw-pill--neutral"}`}
      aria-label={`${label}: ${granted ? "granted" : "revoked"}`}
      style={{ width: "100%", justifyContent: "center" }}
    >
      {showCheck && granted ? "✓ " : ""}
      {label}
    </span>
  );
}

const PERMISSION_PILL_WIDTH: Record<keyof PermissionSet, number> = {
  read: 44,
  write: 48,
  delete: 52,
};

export function PermissionBadges({
  permissions,
  wrap = false,
}: {
  permissions: PermissionSet;
  wrap?: boolean;
}): React.JSX.Element {
  return (
    <Group gap={wrap ? 4 : 6} wrap={wrap ? "wrap" : "nowrap"} role="list" aria-label="Permissions">
      {PERMISSIONS.map((permission) => (
        <Box
          key={permission.key}
          component="span"
          role="listitem"
          w={PERMISSION_PILL_WIDTH[permission.key]}
          style={{ display: "inline-flex" }}
        >
          <PermissionPill permission={permission.key} granted={permissions[permission.key]} />
        </Box>
      ))}
    </Group>
  );
}

export function CountBadge({ value }: { value: number }): React.JSX.Element {
  return <span className="xw-pill xw-pill--neutral xw-numeric">{value}</span>;
}

export function ConsoleCard({
  children,
  className,
  padding = "lg",
}: {
  children: ReactNode;
  className?: string;
  padding?: number | string;
}): React.JSX.Element {
  return (
    <Paper className={`xw-console-card${className ? ` ${className}` : ""}`} radius={12} p={padding}>
      {children}
    </Paper>
  );
}

const ACTIVITY_LABELS: Record<string, string> = {
  upload: "Uploaded",
  edit: "Edited",
  download: "Downloaded",
  delete: "Moved to trash",
  bulk_delete: "Moved selected items to trash",
  bulk_zip: "Downloaded selected items",
  restore: "Restored",
  mkdir: "Created folder",
  copy: "Copied",
  move: "Moved",
  admin_user_upsert: "Saved user",
  admin_user_delete: "Removed user",
  admin_ldap_update: "Updated LDAP config",
  admin_trash_restore: "Restored from trash",
  admin_trash_delete: "Deleted from trash",
  admin_audit_purge: "Purged history",
};

export function activityLabel(method: string): string {
  return ACTIVITY_LABELS[method] || method.replace(/^admin_/, "").replace(/_/g, " ");
}

export type ActivityDetails = { summary: string | null; paths: string[] };

export function activityDetails(event: ActivityEvent): ActivityDetails {
  if (!event.details) return { summary: null, paths: [] };
  try {
    const value: unknown = JSON.parse(event.details);
    if (!value || typeof value !== "object" || Array.isArray(value)) {
      return { summary: null, paths: [] };
    }
    const details = value as Record<string, unknown>;
    const paths = Array.isArray(details.paths)
      ? details.paths.filter((path): path is string => typeof path === "string" && path.length > 0)
      : [];
    const rawCount = Number(details.count ?? details.restored ?? details.deleted);
    const countLabel = Number.isFinite(rawCount) && rawCount > 0 ? count(rawCount, "item") : null;
    if (paths.length) {
      const preview = paths.slice(0, 3).join(", ");
      const remaining = paths.length - 3;
      return {
        summary: `${countLabel ? `${countLabel}: ` : ""}${preview}${remaining > 0 ? `, +${remaining} more` : ""}`,
        paths,
      };
    }
    if (countLabel) return { summary: countLabel, paths };
    if (event.method === "upload" && Number.isFinite(Number(details.bytes))) {
      return { summary: formatBytes(Number(details.bytes)), paths };
    }
    if (event.method === "admin_user_upsert" || event.method === "admin_user_delete") {
      return { summary: typeof details.username === "string" ? details.username : null, paths };
    }
    if (event.method === "admin_audit_purge") {
      const days = Number(details.older_than_days);
      return { summary: Number.isFinite(days) ? `Older than ${days} days` : null, paths };
    }
    return { summary: null, paths };
  } catch {
    return { summary: null, paths: [] };
  }
}

export function usernameError(value: string): string | null {
  const username = value.trim();
  if (!username) return "Enter a username.";
  if (username === "*") return "A username cannot be the wildcard.";
  if (username.includes("/")) return "A username cannot contain a slash.";
  if (username.length > 128) return "A username is limited to 128 characters.";
  if ([...username].some((char) => char.charCodeAt(0) < 32 || char.charCodeAt(0) === 127))
    return "A username cannot contain control characters.";
  return null;
}

export function StatValue({ children }: { children: ReactNode }): React.JSX.Element {
  return (
    <Text component="div" className="xw-kpi-value">
      {children}
    </Text>
  );
}

export function EmptyPad(): React.JSX.Element {
  return <Box p="md" />;
}
