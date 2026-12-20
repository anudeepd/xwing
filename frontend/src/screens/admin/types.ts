/**
 * Shapes shared by the admin console views. The server owns these payloads
 * (`/api/admin/*`); nothing here derives state, it only names the contract.
 */

export type PermissionSet = { read: boolean; write: boolean; delete: boolean };

export type UserRecord = { username: string; permissions: PermissionSet };

export type SystemHealth = {
  healthy: boolean;
  version: string;
  uptime_seconds: number;
  memory_rss_bytes: number;
  memory_budget_bytes?: number;
  active_connections: number;
  max_connections?: number;
};

export type VolumeMetrics = {
  total_bytes: number;
  available_bytes: number;
  root?: string;
};

export type Metrics = {
  configured_users: number;
  active_users: number;
  activity_events: number;
  active_window_minutes: number;
  storage: { files: number; bytes: number };
  trash: { items: number; bytes: number };
  system?: SystemHealth;
  volume?: VolumeMetrics;
};

export type ActivityEvent = {
  occurred_at: string;
  username: string;
  method: string;
  path: string;
  details: string | null;
  status_code: number;
  duration_ms: number;
};

export type ActivitySummary = {
  event_count: number;
  active_users: number;
  by_user: { username: string; event_count: number }[];
};

export type TrashItem = { path: string; kind: string; size: number };

export type TrashTransaction = {
  transaction_id: string;
  user: string;
  created: string;
  size: number;
  items: TrashItem[];
};

export type AdminBootstrap = { user: string; ldapConfigured: boolean };

export type UsersPayload = { users: UserRecord[]; default: PermissionSet | null };

export type ActivityPayload = { events: ActivityEvent[]; summary: ActivitySummary };

export type TrashPayload = { transactions: TrashTransaction[] };

export type ActivityFilters = { username: string; since: string; scope: string };

export type AdminTab = "overview" | "users" | "activity" | "trash";

export type UserFormValues = {
  username: string;
  originalUsername: string | null;
  permissions: PermissionSet;
};

export type PurgeFormValues = { olderThanDays: number };

export const TAB_NAMES: AdminTab[] = ["overview", "users", "activity", "trash"];

export const TAB_LABELS: Record<AdminTab, string> = {
  overview: "Overview",
  users: "Users",
  activity: "Activity",
  trash: "Trash",
};

export const DEFAULT_FILTERS: ActivityFilters = { username: "", since: "", scope: "file" };

export const EMPTY_PERMISSIONS: PermissionSet = { read: true, write: false, delete: false };

export const PERMISSIONS: { key: keyof PermissionSet; label: string }[] = [
  { key: "read", label: "Read" },
  { key: "write", label: "Write" },
  { key: "delete", label: "Delete" },
];
