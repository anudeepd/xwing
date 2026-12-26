import { createRoot, type Root } from "react-dom/client";

import { AppProviders } from "./providers";
import { BrowserApp } from "./screens/browser/browser";
import { dismissBootCard } from "./shared.js";
import { renderStartupError } from "./startup-error";
import { parseBootstrap } from "./types";
import type { XwingBootstrapV1 } from "./types";

function readBootstrap(): XwingBootstrapV1 {
  const node = document.getElementById("xwing-bootstrap");
  if (!node?.textContent) throw new Error("X-wing bootstrap data is missing");
  return parseBootstrap(JSON.parse(node.textContent));
}

function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : "Something went wrong";
}

declare global {
  interface Window {
    /** The live file-browser root, so tests can unmount the tree and exercise cleanup. */
    __xwingAppRoot?: Root;
  }
}

try {
  const rootElement = document.getElementById("xwing-root");
  if (!rootElement) throw new Error("X-wing root is missing");
  window.__xwingAppRoot?.unmount();
  const root = createRoot(rootElement);
  window.__xwingAppRoot = root;
  root.render(
    <AppProviders>
      <BrowserApp initial={readBootstrap()} />
    </AppProviders>,
  );
} catch (error) {
  const root = document.getElementById("xwing-root") || document.body;
  dismissBootCard();
  renderStartupError(root, errorMessage(error), () => location.reload());
}
