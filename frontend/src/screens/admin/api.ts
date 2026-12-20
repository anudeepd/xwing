/**
 * Console-wide transport: the authenticated fetch wrapper, the response
 * notifications, and the cache invalidation contract that keeps the bento
 * metrics, the activity preview and the current view in step after a write.
 */
import { notifications } from "@mantine/notifications";
import type { QueryClient } from "@tanstack/react-query";
import { createAuthSession } from "../../shared.js";
import type { ActivityFilters } from "./types";

const FEEDBACK_DURATION_MS = 5200;
const ACTIVITY_LIMIT = "200";
const PREVIEW_LIMIT = "8";

export const authSession = createAuthSession({
  idleTimeoutSeconds: Number(document.body.dataset.authIdleTimeout || "0"),
});

export function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : "Something went wrong";
}

export function notifySuccess(message: string): void {
  notifications.show({ color: "green", message, autoClose: FEEDBACK_DURATION_MS });
}

export function notifyError(error: unknown): void {
  notifications.show({
    color: "red",
    title: "Request failed",
    message: errorMessage(error),
    autoClose: false,
    withCloseButton: true,
  });
}

export async function adminApi<T>(url: string, init?: RequestInit): Promise<T> {
  const response = await authSession.authFetch(url, {
    credentials: "same-origin",
    ...init,
    headers: { "Content-Type": "application/json", ...(init?.headers || {}) },
  });
  if (!response.ok) {
    let message = `Request failed (${response.status})`;
    try {
      const body = (await response.json()) as { detail?: string };
      message = body.detail || message;
    } catch {
      /* the status is the message */
    }
    throw new Error(message);
  }
  return response.json() as Promise<T>;
}

export function activityQueryString(filters: ActivityFilters): string {
  const params = new URLSearchParams({ limit: ACTIVITY_LIMIT });
  if (filters.username) params.set("username", filters.username);
  if (filters.since) params.set("since", `${filters.since}T00:00:00+00:00`);
  params.set("scope", filters.scope);
  return `/api/admin/activity?${params.toString()}`;
}

/** The overview's preview: latest file events only, its own cache entry. */
export const ACTIVITY_PREVIEW_URL = `/api/admin/activity?limit=${PREVIEW_LIMIT}&scope=file`;

/**
 * Invalidate one view plus the shared surfaces. A write to users, trash or
 * the audit log changes the bento counts and the recent-activity preview, so
 * both follow every mutation; the view's own key is passed explicitly.
 */
export function invalidateAdmin(
  client: QueryClient,
  key: "metrics" | "users" | "trash" | "activity",
): void {
  void client.invalidateQueries({ queryKey: ["admin", key] });
  void client.invalidateQueries({ queryKey: ["admin", "activity-preview"] });
  if (key !== "metrics") {
    void client.invalidateQueries({ queryKey: ["admin", "metrics"] });
  }
}
