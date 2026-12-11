import { DIRECTORY_MEDIA_TYPE, encodePath, parseBootstrap } from "../../types";
import type { XwingBootstrapV1 } from "../../types";
import { beginAuthRedirect, startAuthActivityHeartbeat } from "../../shared.js";
import type { FailureNotice, PermissionDetails } from "../../components/ErrorDetails";

export type { FailureNotice, PermissionDetails };

/** A failure carrying the server's permission diagnostics, when it sent any. */
export class Failure extends Error {
  readonly technical: PermissionDetails | undefined;

  constructor(message: string, technical?: PermissionDetails) {
    super(message);
    this.name = "Failure";
    this.technical = technical;
  }
}

/**
 * User-facing copy for the statuses the file browser can actually hit; the
 * server's raw status code is never shown. Anything unmapped falls back to
 * the server's own detail message.
 */
const STATUS_COPY: Record<number, string> = {
  405: "A folder or file with that name already exists.",
  403: "You don't have permission for that.",
  404: "That file or folder no longer exists.",
  409: "That name is already taken.",
  412: "That name is already taken.",
  413: "That file is too large.",
  507: "Not enough space on the server.",
};

export function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : "Something went wrong";
}

export function errorFailure(error: unknown): FailureNotice {
  return {
    message: errorMessage(error),
    technical: error instanceof Failure ? error.technical : undefined,
  };
}

export async function responseFailure(response: Response): Promise<FailureNotice> {
  const mapped = STATUS_COPY[response.status];
  try {
    const body = await response.json() as {
      detail?: string;
      technical?: PermissionDetails;
    };
    return {
      message: mapped ?? (body.detail || `Request failed (${response.status})`),
      technical: body.technical,
    };
  } catch {
    return {
      message: mapped ?? `Request failed (${response.status})`,
      technical: undefined,
    };
  }
}

function isLoginUrl(url: string | undefined): boolean {
  if (!url) return false;
  try {
    return new URL(url, location.href).pathname === "/_auth/login";
  } catch {
    return false;
  }
}

/**
 * Fetch that asks the server for technical permission details and routes an
 * auth challenge (401, or a redirect that landed on the login page) into the
 * shared session-expiry overlay instead of surfacing it as a data error.
 */
export async function authFetch(input: RequestInfo | URL, init?: RequestInit): Promise<Response> {
  const headers = new Headers(init?.headers);
  headers.set("X-Xwing-Error-Details", "1");
  const response = await fetch(input, { ...init, headers });
  if (response.status === 401 || isLoginUrl(response.url)) {
    beginAuthRedirect();
    throw new Error("authentication required");
  }
  return response;
}

async function assertOk(response: Response): Promise<Response> {
  if (!response.ok) {
    const failure = await responseFailure(response);
    throw new Failure(failure.message, failure.technical);
  }
  return response;
}

/** Read one directory listing (the bootstrap shape) from the server. */
export async function fetchDirectory(path: string, signal?: AbortSignal): Promise<XwingBootstrapV1> {
  const response = await authFetch(encodePath(path), {
    headers: { Accept: DIRECTORY_MEDIA_TYPE },
    ...(signal ? { signal } : {}),
  });
  if (!response.ok) {
    const failure = await responseFailure(response);
    throw new Failure(failure.message, failure.technical);
  }
  if (!response.headers.get("content-type")?.includes(DIRECTORY_MEDIA_TYPE)) {
    throw new Error("The server returned an unexpected response");
  }
  return parseBootstrap(await response.json());
}

/** Create a folder (`target` already carries its encoded name and slash). */
export async function mkdirRequest(target: string): Promise<void> {
  await assertOk(await authFetch(target, { method: "MKCOL" }));
}

/**
 * Rename within the same directory: a WebDAV MOVE with Overwrite refused, so
 * renaming onto an existing name reports a conflict instead of silently
 * replacing the other item.
 */
export async function renameRequest(path: string, destination: string): Promise<void> {
  await assertOk(await authFetch(path, {
    method: "MOVE",
    headers: { Destination: destination, Overwrite: "F" },
  }));
}

export interface DeleteResult {
  transaction_id?: string;
}

/** Delete one path, or many through the bulk endpoint (recoverable trash). */
export async function deleteRequest(paths: string[]): Promise<DeleteResult> {
  const response = paths.length === 1
    ? await assertOk(await authFetch(paths[0]!, { method: "DELETE" }))
    : await assertOk(await authFetch("/_bulk/delete", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ paths }),
      }));
  return await response.json().catch(() => ({})) as DeleteResult;
}

export interface RestoreResult {
  restored?: number;
}

/** Undo a delete by restoring its trash transaction. */
export async function restoreRequest(transaction: string): Promise<RestoreResult> {
  const response = await assertOk(await authFetch(`/api/restore/${transaction}`, { method: "POST" }));
  return await response.json().catch(() => ({})) as RestoreResult;
}

export function contentDispositionFilename(header: string | null): string | null {
  const match = header?.match(/filename\*?=(?:UTF-8'')?"?([^";]+)"?/i);
  return match?.[1] ? decodeURIComponent(match[1]) : null;
}

export function downloadBlob(blob: Blob, filename: string): void {
  const url = URL.createObjectURL(blob);
  const link = document.createElement("a");
  link.href = url;
  link.download = filename;
  link.click();
  window.setTimeout(() => URL.revokeObjectURL(url), 1000);
}

/**
 * Build an archive of the selection on the server and download it. The
 * heartbeat keeps the session alive while the server zips a large selection.
 */
export async function downloadZipRequest(paths: string[], base: string): Promise<string> {
  const stopHeartbeat = startAuthActivityHeartbeat();
  try {
    const response = await assertOk(await authFetch("/_bulk/zip", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ paths, base }),
    }));
    const filename = contentDispositionFilename(response.headers.get("content-disposition")) || "xwing-selection.zip";
    downloadBlob(await response.blob(), filename);
    return filename;
  } finally {
    stopHeartbeat();
  }
}
