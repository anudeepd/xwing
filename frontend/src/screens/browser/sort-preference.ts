import { normalizeSortPreference } from "../../sort";
import type { SortEntry } from "../../sort";

const SORT_STORAGE_VERSION = "v2";

function sortStorageKey(user: string): string {
  return `xwing.sort.${SORT_STORAGE_VERSION}.${user}`;
}

/** Multi-key sort survives reloads per user; storage failures fall back. */
export function readSort(user: string): SortEntry[] {
  try {
    return normalizeSortPreference(
      JSON.parse(localStorage.getItem(sortStorageKey(user)) || "null") as unknown,
    );
  } catch {
    return normalizeSortPreference(null);
  }
}

export function writeSort(user: string, entries: SortEntry[]): void {
  try {
    localStorage.setItem(sortStorageKey(user), JSON.stringify(entries));
  } catch {
    /* Storage can be unavailable (private mode); the sort still applies now. */
  }
}
