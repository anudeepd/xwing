/** Cross-platform shortcut labels for tooltips (DESIGN.md §5). */

interface UserAgentDataLike {
  platform?: string;
}

interface NavigatorWithUserAgentData extends Navigator {
  userAgentData?: UserAgentDataLike;
}

export function isMacPlatform(): boolean {
  if (typeof navigator === "undefined") return false;
  const uaData = (navigator as NavigatorWithUserAgentData).userAgentData;
  const source = uaData?.platform || navigator.platform || navigator.userAgent || "";
  return /mac|iphone|ipad|ipod/i.test(source);
}

/** "⌘" on macOS, "Ctrl" on Windows/Linux. */
export function modKeyLabel(): string {
  return isMacPlatform() ? "⌘" : "Ctrl";
}

/** e.g. `Save changes (⌘S)` or `Save changes (Ctrl+S)`. */
export function commandHint(label: string, key: string): string {
  const mod = modKeyLabel();
  const combo = mod === "⌘" ? `${mod}${key}` : `${mod}+${key}`;
  return `${label} (${combo})`;
}
