import { Store, useStore } from "@tanstack/react-store";
import { UploadManager } from "../../upload-manager";
import type { UploadSnapshot } from "../../upload-manager";

/**
 * The one upload queue for this page, bridged into a TanStack Store so the
 * dock (and anything else that needs queue state) reads it with `useStore`
 * instead of subscribing by hand. The manager stays the engine — chunking,
 * retries and resume are unchanged — the store is only its reactive mirror.
 */
export const uploadManager = new UploadManager();

export const uploadStore = new Store<UploadSnapshot>(uploadManager.getSnapshot());

uploadManager.subscribe(() => {
  uploadStore.setState(() => uploadManager.getSnapshot());
});

/** The current upload snapshot, re-rendering the caller on every publish. */
export function useUploadSnapshot(): UploadSnapshot {
  return useStore(uploadStore, (snapshot) => snapshot);
}

export type { UploadSnapshot };
