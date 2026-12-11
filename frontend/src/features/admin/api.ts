import { formatBytes } from "../../format";

export type PermissionSet = { read: boolean; write: boolean; delete: boolean };

export type UserRecord = { username: string; permissions: PermissionSet };

export type UsersResponse = { users: UserRecord[]; default: PermissionSet | null };

export type Metrics = {
  configured_users: number;
  active_users: number;
  activity_events: number;
  active_window_minutes: number;
  storage: { files: number; bytes: number };
  trash: { items: number; bytes: number };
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

export type ActivityResponse = { events: ActivityEvent[]; summary: ActivitySummary };

export type TrashItem = { path: string; kind: string; size: number };

export type TrashTransaction = {
  transaction_id: string;
  user: string;
  created: string;
  size: number;
  items: TrashItem[];
};

export type TrashResponse = { transactions: TrashTransaction[] };

export type AdminBootstrap = { user: string; ldapConfigured: boolean };

export type ActivityFilters = { username: string; since: string; scope: string };

export type AuthFetch = (input: RequestInfo | URL, init?: RequestInit) => Promise<Response>;

export const ACTIVITY_LIMIT = "200";

export const DEFAULT_ACTIVITY_FILTERS: ActivityFilters = { username: "", since: "", scope: "file" };

function count(value: number, noun: string): string {
  return `${value} ${noun}${value === 1 ? "" : "s"}`;
}

export const overviewAnnouncement = (metrics: Metrics): string =>
  `Overview loaded: ${count(metrics.configured_users, "user")}, ${count(metrics.activity_events, "event")}, ${count(metrics.storage.files, "file")}.`;

export const usersAnnouncement = (total: number): string =>
  `Users loaded: ${count(total, "configured user")}.`;

export const activityAnnouncement = (total: number): string =>
  `Activity loaded: ${count(total, "event")}.`;

export const trashAnnouncement = (total: number): string =>
  `Trash loaded: ${count(total, "transaction")}.`;

/** Mirrors the server's `_normalize_username` rule, so the field can explain
 *  itself before a request the server would answer with a bare 400. */
export function usernameError(value: string): string | null {
  const username = value.trim();
  if (!username) return "Enter a username.";
  if (username === "*") return "A username cannot be the wildcard.";
  if (username.includes("/")) return "A username cannot contain a slash.";
  if (username.length > 128) return "A username is limited to 128 characters.";
  if ([...username].some((char) => char.charCodeAt(0) < 32 || char.charCodeAt(0) === 127)) {
    return "A username cannot contain control characters.";
  }
  return null;
}

export type ActivityDetails = { summary: string | null; paths: string[] };

export function activityDetails(event: ActivityEvent): ActivityDetails {
  if (!event.details) return { summary: null, paths: [] };
  try {
    const value: unknown = JSON.parse(event.details);
    if (!value || typeof value !== "object" || Array.isArray(value)) return { summary: null, paths: [] };
    const details = value as Record<string, unknown>;
    const rawCount = Number(details.count ?? details.restored ?? details.deleted);
    const countLabel = Number.isFinite(rawCount) && rawCount > 0 ? count(rawCount, "item") : null;
    const paths = Array.isArray(details.paths)
      ? details.paths.filter((path): path is string => typeof path === "string" && path.length > 0)
      : [];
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

const ACTIVITY_LABELS: Record<string, string> = {
  upload: "Uploaded",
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
  admin_ldap_update: "Updated LDAPGate config",
  admin_trash_restore: "Restored from trash",
  admin_trash_delete: "Deleted from trash",
  admin_audit_purge: "Purged audit history",
};

export function activityLabel(method: string): string {
  return ACTIVITY_LABELS[method] ?? method.replace(/^admin_/, "").replace(/_/g, " ");
}

export interface SaveUserPayload {
  username: string;
  original_username: string | null;
  permissions: PermissionSet;
}

export interface RestartResult {
  restart_required: boolean;
}

export interface CountResult {
  restored?: number;
  deleted?: number;
  older_than_days?: number;
}

/**
 * Typed admin API client over the session's authenticated fetch. Every call
 * goes out same-origin with a JSON content type, and a failed response throws
 * the server's `detail` (falling back to the status) so callers surface the
 * same words the console has always shown.
 */
export function createAdminApi(authFetch: AuthFetch) {
  async function request<T>(url: string, init?: RequestInit): Promise<T> {
    const response = await authFetch(url, {
      credentials: "same-origin",
      ...init,
      headers: { "Content-Type": "application/json", ...(init?.headers ?? {}) },
    });
    if (!response.ok) {
      let message = `Request failed (${response.status})`;
      try {
        const body = (await response.json()) as { detail?: string };
        message = body.detail || message;
      } catch {
        /* use the status line */
      }
      throw new Error(message);
    }
    return response.json() as Promise<T>;
  }

  return {
    getMetrics: (signal?: AbortSignal): Promise<Metrics> =>
      request<Metrics>("/api/admin/metrics", signal ? { signal } : undefined),
    getUsers: (signal?: AbortSignal): Promise<UsersResponse> =>
      request<UsersResponse>("/api/admin/users", signal ? { signal } : undefined),
    saveUser: (payload: SaveUserPayload): Promise<RestartResult> =>
      request<RestartResult>("/api/admin/users", {
        method: "POST",
        body: JSON.stringify(payload),
      }),
    deleteUser: (username: string): Promise<RestartResult> =>
      request<RestartResult>(`/api/admin/users/${encodeURIComponent(username)}`, { method: "DELETE" }),
    getActivity: (filters: ActivityFilters, signal?: AbortSignal): Promise<ActivityResponse> => {
      const params = new URLSearchParams({ limit: ACTIVITY_LIMIT });
      if (filters.username) params.set("username", filters.username);
      if (filters.since) params.set("since", `${filters.since}T00:00:00+00:00`);
      params.set("scope", filters.scope || "file");
      return request<ActivityResponse>(`/api/admin/activity?${params.toString()}`, signal ? { signal } : undefined);
    },
    purgeActivity: (olderThanDays: string): Promise<CountResult> =>
      request<CountResult>(`/api/admin/activity?older_than_days=${encodeURIComponent(olderThanDays)}`, {
        method: "DELETE",
      }),
    getTrash: (signal?: AbortSignal): Promise<TrashResponse> =>
      request<TrashResponse>("/api/admin/trash", { cache: "no-store", ...(signal ? { signal } : {}) }),
    restoreTrash: (transactionId: string): Promise<CountResult> =>
      request<CountResult>(`/api/admin/trash/${encodeURIComponent(transactionId)}/restore`, { method: "POST" }),
    restoreTrashBatch: (transactionIds: string[]): Promise<CountResult> =>
      request<CountResult>("/api/admin/trash/restore", {
        method: "POST",
        body: JSON.stringify({ transaction_ids: transactionIds }),
      }),
    deleteTrash: (transactionId: string): Promise<CountResult> =>
      request<CountResult>(`/api/admin/trash/${encodeURIComponent(transactionId)}`, { method: "DELETE" }),
    emptyTrash: (): Promise<CountResult> => request<CountResult>("/api/admin/trash", { method: "DELETE" }),
  };
}

export type AdminApi = ReturnType<typeof createAdminApi>;
