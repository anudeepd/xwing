import React from "react";
import { createRoot } from "react-dom/client";
import { LazyMotion, MotionConfig, domMax } from "motion/react";
import { parseBootstrap } from "./types";
import type { XwingBootstrapV1 } from "./types";
import { dismissBootCard } from "./shared.js";
import { renderStartupError } from "./startup-error";
import { Providers } from "./providers";
import { FileBrowser } from "./features/files/FileBrowser";

/**
 * The file browser entry. Everything browser-specific now lives under
 * `features/files/` (the responsive 900px / 640px collapses that used to be
 * `max-[900px]` / `max-[640px]` utilities are in `features/files/files.css`);
 * this module only reads the server bootstrap, mounts the tree inside the
 * shared provider stack (Mantine + TanStack Query — the CSP forbids runtime
 * style injection, so components must never mount outside `<Providers>`),
 * and renders the startup-error shell when bootstrap data cannot be parsed.
 */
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
    __xwingAppRoot?: ReturnType<typeof createRoot>;
  }
}

try {
  const rootElement = document.getElementById("xwing-root");
  if (!rootElement) throw new Error("X-wing root is missing");
  // `domMax`, not `domAnimation`: the toast stack and the upload dock use
  // `layout`, so their siblings glide when one leaves — without the layout
  // feature that prop is silently ignored and neighbours jump.
  window.__xwingAppRoot?.unmount();
  const root = createRoot(rootElement);
  window.__xwingAppRoot = root;
  root.render(
    <LazyMotion features={domMax} strict>
      <MotionConfig reducedMotion="user">
        <Providers>
          <FileBrowser initial={readBootstrap()} />
        </Providers>
      </MotionConfig>
    </LazyMotion>,
  );
} catch (error) {
  const root = document.getElementById("xwing-root") || document.body;
  dismissBootCard();
  renderStartupError(root, errorMessage(error), () => location.reload());
}
