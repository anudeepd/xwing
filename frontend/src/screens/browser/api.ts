import { beginAuthRedirect } from "../../shared.js";
import { DIRECTORY_MEDIA_TYPE, encodePath, parseBootstrap } from "../../types";
import type { XwingBootstrapV1 } from "../../types";

export interface BasePermissionNode {
  role: string;
  path: string;
  requires: string[];
}

export type PermissionNode =
  | (BasePermissionNode & { exists: false })
  | (BasePermissionNode & {
      exists: true;
      kind: string;
      owner: string;
      group: string;
      mode: string;
      symbolic: string;
      access: { read: boolean; write: boolean; execute: boolean };
    });

export interface PermissionDetails {
  operation: string;
  requirement: string;
  reason: string;
  process: { user: string; group: string; groups?: string[] };
  nodes: PermissionNode[];
}

export interface FailureNotice {
  message: string;
  technical: PermissionDetails | undefined;
}

export class Failure extends Error {
  readonly technical: PermissionDetails | undefined;

  constructor(message: string, technical?: PermissionDetails) {
    super(message);
    this.name = "Failure";
    this.technical = technical;
  }
}

export async function authFetch(input: RequestInfo | URL, init?: RequestInit): Promise<Response> {
  const headers = new Headers(init?.headers);
  headers.set("X-Xwing-Error-Details", "1");
  const response = await fetch(input, { ...init, headers });
  if (
    response.status === 401 ||
    new URL(response.url || location.href, location.href).pathname === "/_auth/login"
  ) {
    beginAuthRedirect();
    throw new Error("authentication required");
  }
  return response;
}

/**
 * User-facing copy for the statuses the file browser can actually hit; the
 * server's raw status code is never shown. Anything unmapped falls back to the
 * server's own detail message.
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
    const body = (await response.json()) as { detail?: string; technical?: PermissionDetails };
    return {
      message: mapped ?? (body.detail || `Request failed (${response.status})`),
      technical: body.technical,
    };
  } catch {
    return { message: mapped ?? `Request failed (${response.status})`, technical: undefined };
  }
}

export async function fetchDirectory(path: string, signal: AbortSignal): Promise<XwingBootstrapV1> {
  const response = await authFetch(encodePath(path), {
    headers: { Accept: DIRECTORY_MEDIA_TYPE },
    signal,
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

export function downloadBlob(blob: Blob, filename: string): void {
  const url = URL.createObjectURL(blob);
  const link = document.createElement("a");
  link.href = url;
  link.download = filename;
  link.click();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}

export function contentDispositionFilename(header: string | null): string | null {
  const match = header?.match(/filename\*?=(?:UTF-8'')?"?([^";]+)"?/i);
  return match?.[1] ? decodeURIComponent(match[1]) : null;
}
