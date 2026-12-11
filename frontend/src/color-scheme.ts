/**
 * Colour-scheme bootstrap.
 *
 * This module is built as its own tiny entry (`color-scheme.js`) and linked
 * from the `<head>` of every template, before the stylesheet, so the stored
 * scheme is on `<html data-mantine-color-scheme>` before first paint. It must
 * stay dependency-free and synchronous: the strict CSP forbids inline scripts,
 * and a flash of the wrong scheme is exactly what this entry prevents.
 *
 * Mantine's `localStorageColorSchemeManager` uses this same storage key by
 * default, and `providers.tsx` relies on that default. App entries must not
 * import this module at runtime: Rollup would turn this entry into a shared
 * ES-module chunk (with `import`/`export` statements) that the classic
 * blocking `<script>` in `<head>` cannot execute. Type-only imports are fine.
 */

export type StoredScheme = "light" | "dark" | "auto";

export type ResolvedScheme = "light" | "dark";

/** Must match `localStorageColorSchemeManager`'s default key in `providers.tsx`. */
export const COLOR_SCHEME_STORAGE_KEY = "mantine-color-scheme-value";

/** The element the scheme attribute is written to. */
export interface SchemeTarget {
  setAttribute: (name: string, value: string) => void;
}

export function isStoredScheme(value: string | null | undefined): value is StoredScheme {
  return value === "light" || value === "dark" || value === "auto";
}

/**
 * Resolve a stored value to the scheme that should be painted: an explicit
 * `light`/`dark` wins, and `auto`, `null`, or anything unrecognised follows
 * the operating system's `prefers-color-scheme`.
 */
export function resolveScheme(stored: string | null, prefersDark: boolean): ResolvedScheme {
  if (stored === "light" || stored === "dark") return stored;
  return prefersDark ? "dark" : "light";
}

function defaultPrefersDark(): boolean {
  try {
    return (
      typeof globalThis.matchMedia === "function" &&
      globalThis.matchMedia("(prefers-color-scheme: dark)").matches
    );
  } catch {
    return false;
  }
}

function defaultStoredScheme(): string | null {
  try {
    return globalThis.localStorage?.getItem(COLOR_SCHEME_STORAGE_KEY) ?? null;
  } catch {
    return null;
  }
}

function defaultTarget(): SchemeTarget | undefined {
  const doc = (globalThis as { document?: Document }).document;
  return doc?.documentElement;
}

/** Browser-chrome colours, matching `--xw-bg` in `style.css` and the templates. */
const THEME_COLORS: Record<ResolvedScheme, string> = {
  light: "#f7f6fa",
  dark: "#080b12",
};

/**
 * Point the browser chrome (`<meta name="theme-color">`) at the *resolved*
 * scheme, which may differ from the OS preference when a stored explicit
 * scheme wins. The media-scoped metas in the templates stay untouched as
 * the JS-off fallback; a single unconditional meta marked
 * `data-xw-active="true"` carries the resolved colour instead. It is
 * inserted as the first child of `<head>` so first-matching-meta user
 * agents prefer it over the media-scoped fallbacks, and later calls update
 * it in place rather than adding duplicates. Every failure (no document,
 * no `<head>`, a DOM that throws) is a safe no-op: this is cosmetic and
 * must never break bootstrap. `theme-toggle.tsx` carries a small duplicate
 * of this logic because it must not runtime-import this classic-script
 * entry; keep the two in sync.
 */
export function syncThemeColor(doc: Document | null | undefined, resolved: ResolvedScheme): void {
  try {
    const head = doc?.head;
    if (!doc || !head) return;
    const content = resolved === "dark" ? THEME_COLORS.dark : THEME_COLORS.light;
    let existing: Element | null = null;
    try {
      existing =
        typeof doc.querySelector === "function"
          ? doc.querySelector('meta[name="theme-color"][data-xw-active="true"]')
          : null;
    } catch {
      existing = null;
    }
    if (existing) {
      existing.setAttribute("name", "theme-color");
      existing.setAttribute("data-xw-active", "true");
      existing.setAttribute("content", content);
      try {
        existing.removeAttribute("media");
      } catch {
        // A minimal meta double may not implement removeAttribute; the
        // content above is already correct, so this stays a no-op.
      }
      return;
    }
    if (typeof doc.createElement !== "function") return;
    const meta = doc.createElement("meta");
    meta.setAttribute("name", "theme-color");
    meta.setAttribute("data-xw-active", "true");
    meta.setAttribute("content", content);
    if (typeof head.insertBefore === "function") {
      try {
        head.insertBefore(meta, head.firstChild);
        return;
      } catch {
        // Fall through to appendChild below.
      }
    }
    head.appendChild(meta);
  } catch {
    // Theme colour is cosmetic; never break page bootstrap over it.
  }
}

/**
 * Apply the resolved scheme to `target` (the document element by default) and
 * return the scheme that was applied. Every argument is optional so the
 * bootstrap below, unit tests under jsdom, and any non-browser caller can all
 * use it: omitted values are read from `localStorage` and `matchMedia`, and a
 * missing document makes the call a safe no-op that still returns the
 * resolved scheme.
 */
export function applyStoredScheme(
  stored?: string | null,
  prefersDark?: boolean,
  target?: SchemeTarget,
): ResolvedScheme {
  const scheme = resolveScheme(
    stored === undefined ? defaultStoredScheme() : stored,
    prefersDark === undefined ? defaultPrefersDark() : prefersDark,
  );
  const element = target ?? defaultTarget();
  try {
    element?.setAttribute("data-mantine-color-scheme", scheme);
  } catch {
    // A read-only or exotic target must never break page bootstrap.
  }
  syncThemeColor((globalThis as { document?: Document }).document, scheme);
  return scheme;
}

// Apply immediately when executed in a browser. Guarded so importing this
// module under Node/jsdom without a document stays harmless, and so bundlers
// that tree-shake the side effect still keep the call in this entry.
if (typeof globalThis.document !== "undefined") {
  applyStoredScheme();
}
