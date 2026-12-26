import {
  act,
  createElement,
  type ComponentType,
  type ReactElement,
} from "../../frontend/node_modules/react";
import { createRoot, type Root } from "../../frontend/node_modules/react-dom/client";
import { MantineProvider } from "../../frontend/node_modules/@mantine/core/esm/index.mjs";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { AuthOverlay } from "../../frontend/src/auth-overlay";
import { AppNavbar } from "../../frontend/src/components/app-navbar";
import { ThemeToggle } from "../../frontend/src/color-scheme-switch";
import { trapFocus } from "../../frontend/src/focus-trap";
import { useModalFocus } from "../../frontend/src/keyboard";
import { commandHint, isMacPlatform, modKeyLabel } from "../../frontend/src/platform";
import { AppProviders } from "../../frontend/src/providers";

(globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT =
  true;

const roots: Root[] = [];
const containers: HTMLElement[] = [];

function installMatchMedia(): void {
  window.matchMedia = vi.fn(() => ({
    matches: false,
    media: "",
    onchange: null,
    addEventListener: vi.fn(),
    removeEventListener: vi.fn(),
    addListener: vi.fn(),
    removeListener: vi.fn(),
    dispatchEvent: vi.fn(() => false),
  })) as unknown as typeof window.matchMedia;
}

async function renderElement(element: ReactElement): Promise<HTMLElement> {
  const container = document.createElement("div");
  document.body.append(container);
  const root = createRoot(container);
  roots.push(root);
  containers.push(container);
  await act(async () => {
    root.render(element);
  });
  return container;
}

beforeEach(() => {
  installMatchMedia();
});

afterEach(async () => {
  for (const root of roots.splice(0)) {
    await act(async () => {
      root.unmount();
    });
  }
  for (const container of containers.splice(0)) container.remove();
  const appWindow = window as typeof window & { __xwingAppRoot?: Root };
  appWindow.__xwingAppRoot?.unmount();
  appWindow.__xwingAppRoot = undefined;
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  document.body.innerHTML = "";
  document.head.innerHTML = "";
});

// app.tsx runs its startup side effects when imported, so each failure mode needs
// a fresh module instance with its own query specifier; a static import would
// execute the startup path only once.
describe("app startup fallbacks", () => {
  it("reports missing bootstrap data through the startup shell", async () => {
    document.body.innerHTML = '<div id="xwing-root"></div>';
    await import("../../frontend/src/app.tsx?small-modules-missing-bootstrap");
    const panel = document.querySelector(".boot-error");
    expect(panel?.textContent).toContain("X-wing bootstrap data is missing");
  });

  it("falls back to document.body when the app root is missing", async () => {
    document.body.innerHTML = "<div>placeholder</div>";
    await import("../../frontend/src/app.tsx?small-modules-missing-root");
    const panel = document.querySelector(".boot-error");
    expect(panel).not.toBeNull();
    expect(document.body.textContent).toContain("X-wing root is missing");
  });

  it("renders the generic startup message for a non-Error failure and reloads on click", async () => {
    document.body.innerHTML = '<div id="xwing-root"></div>';
    const script = document.createElement("script");
    script.id = "xwing-bootstrap";
    script.type = "application/json";
    Object.defineProperty(script, "textContent", {
      configurable: true,
      get() {
        throw "unreadable bootstrap";
      },
    });
    document.body.append(script);
    const reload = vi.fn();
    vi.stubGlobal("location", {
      origin: "http://localhost",
      href: "http://localhost/",
      pathname: "/",
      search: "",
      hash: "",
      reload,
    });

    await import("../../frontend/src/app.tsx?small-modules-non-error");
    expect(document.querySelector(".boot-error span")?.textContent).toBe("Something went wrong");
    const reloadButton = document.querySelector<HTMLButtonElement>(".boot-error button");
    await act(async () => {
      reloadButton?.click();
    });
    expect(reload).toHaveBeenCalledOnce();
  });
});

describe("auth overlay action", () => {
  it("redirects to login when the expired action is clicked", async () => {
    const assign = vi.fn();
    vi.stubGlobal("location", {
      origin: "http://localhost",
      href: "http://localhost/",
      pathname: "/",
      search: "",
      hash: "",
      assign,
    });
    const container = await renderElement(
      createElement(AppProviders, null, createElement(AuthOverlay, { kind: "expired" })),
    );
    const action = container.querySelector<HTMLButtonElement>("button");
    expect(action?.textContent).toBe("Sign in now");
    await act(async () => {
      action?.click();
    });
    expect(assign).toHaveBeenCalledWith("/_auth/login?redirect=%2F");
  });
});

describe("theme toggle", () => {
  it("normalizes an unrecognized stored color scheme to auto", async () => {
    const manager = {
      get: () => "sepia",
      set: vi.fn(),
      subscribe: vi.fn(),
      unsubscribe: vi.fn(),
      clear: vi.fn(),
    };
    const container = await renderElement(
      createElement(
        MantineProvider as unknown as ComponentType<Record<string, unknown>>,
        { colorSchemeManager: manager },
        createElement(ThemeToggle),
      ),
    );
    const toggle = container.querySelector<HTMLButtonElement>('button[aria-label^="Theme:"]');
    expect(toggle?.getAttribute("aria-label")).toBe("Theme: Auto · Click to cycle. Next: Light");
  });
});

describe("trapFocus boundary handling", () => {
  it("does not wrap Tab when focus is inside and away from the boundary", () => {
    vi.spyOn(Element.prototype, "getClientRects").mockImplementation(function () {
      return [{ width: 10, height: 10 } as DOMRect] as unknown as DOMRectList;
    });
    document.body.innerHTML = `
      <div id="root">
        <button id="first">First</button>
        <button id="middle">Middle</button>
        <button id="last">Last</button>
      </div>
    `;
    const root = document.getElementById("root")!;
    const first = document.getElementById("first")!;
    const last = document.getElementById("last")!;
    const teardown = trapFocus(root);
    expect(document.activeElement).toBe(first);

    const forward = new KeyboardEvent("keydown", { key: "Tab", bubbles: true, cancelable: true });
    root.dispatchEvent(forward);
    expect(forward.defaultPrevented).toBe(false);

    last.focus();
    const backward = new KeyboardEvent("keydown", {
      key: "Tab",
      shiftKey: true,
      bubbles: true,
      cancelable: true,
    });
    root.dispatchEvent(backward);
    expect(backward.defaultPrevented).toBe(false);
    teardown();
  });
});

describe("useModalFocus", () => {
  it("dismisses a dismissible modal on Escape", async () => {
    const onDismiss = vi.fn();
    function Dialog() {
      const ref = useModalFocus<HTMLDivElement>(onDismiss);
      return createElement("div", { ref }, createElement("button", null, "OK"));
    }
    const container = await renderElement(createElement(Dialog));
    const modal = container.querySelector("div")!;
    await act(async () => {
      modal.dispatchEvent(
        new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }),
      );
    });
    expect(onDismiss).toHaveBeenCalledOnce();
  });
});

describe("platform shortcut labels", () => {
  it("handles a missing navigator and empty platform strings", () => {
    vi.stubGlobal("navigator", undefined);
    expect(isMacPlatform()).toBe(false);
    expect(modKeyLabel()).toBe("Ctrl");

    vi.stubGlobal("navigator", {
      userAgentData: { platform: "" },
      platform: "",
      userAgent: "",
    });
    expect(isMacPlatform()).toBe(false);
    expect(commandHint("Find in file", "F")).toBe("Find in file (Ctrl+F)");
  });

  it("uses the command key on Apple platforms", () => {
    vi.stubGlobal("navigator", {
      userAgentData: { platform: "iPhone" },
      platform: "",
      userAgent: "",
    });
    expect(isMacPlatform()).toBe(true);
    expect(modKeyLabel()).toBe("⌘");
    expect(commandHint("Save changes", "S")).toBe("Save changes (⌘S)");

    vi.stubGlobal("navigator", { platform: "MacIntel", userAgent: "" });
    expect(isMacPlatform()).toBe(true);
  });
});

describe("app navbar controls", () => {
  it("renders the close control and only positive transfer counts as badges", async () => {
    const onNavigate = vi.fn();
    const onSignOut = vi.fn();
    const onClose = vi.fn();
    const container = await renderElement(
      createElement(
        AppProviders,
        null,
        createElement(AppNavbar, {
          userName: "alice",
          authenticated: true,
          isAdmin: true,
          active: "files",
          storage: { files: 2, bytes: 512, capacityBytes: 1024 },
          transfersCount: 0,
          onNavigate,
          onSignOut,
          onClose,
        }),
        createElement(AppNavbar, {
          userName: "",
          authenticated: false,
          isAdmin: false,
          active: "admin",
          transfersCount: -1,
          onNavigate,
          onSignOut,
        }),
        createElement(AppNavbar, {
          userName: "bob",
          authenticated: true,
          isAdmin: false,
          active: "admin",
          transfersCount: 3,
          onNavigate,
          onSignOut,
        }),
      ),
    );

    const close = container.querySelector<HTMLButtonElement>(
      'button[aria-label="Close navigation"]',
    );
    expect(close).not.toBeNull();
    await act(async () => {
      close?.click();
    });
    expect(onClose).toHaveBeenCalledOnce();

    const badges = [...container.querySelectorAll(".xw-nav-badge")].map((node) => node.textContent);
    expect(badges).toEqual(["3"]);
    expect(container.textContent).toContain("Storage");
    expect(container.textContent).toContain("512 B / 1.0 KB");

    const filesLink = container.querySelector<HTMLAnchorElement>('a[data-nav="files"]')!;
    await act(async () => {
      filesLink.click();
    });
    expect(onNavigate).toHaveBeenCalledWith("files", expect.anything());

    const signOutButtons = [
      ...container.querySelectorAll<HTMLButtonElement>('button[aria-label="Sign out"]'),
    ];
    expect(signOutButtons).toHaveLength(2);
    await act(async () => {
      signOutButtons[0]?.click();
    });
    expect(onSignOut).toHaveBeenCalledOnce();
  });
});
