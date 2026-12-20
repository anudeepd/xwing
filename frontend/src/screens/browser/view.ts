export type ViewMode = "list" | "grid";

const VIEW_STORAGE_KEY = "xwing.view";

/** The chosen file view is a per-browser preference, not URL state. */
export function readView(): ViewMode {
  try {
    return localStorage.getItem(VIEW_STORAGE_KEY) === "grid" ? "grid" : "list";
  } catch {
    return "list";
  }
}

export function writeView(view: ViewMode): void {
  try {
    localStorage.setItem(VIEW_STORAGE_KEY, view);
  } catch {
    /* Storage can be unavailable (private mode); the view still applies now. */
  }
}
