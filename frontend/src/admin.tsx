import React from "react";
import { createRoot } from "react-dom/client";
import { LazyMotion, MotionConfig, domAnimation } from "motion/react";
import { Providers } from "./providers";
import { AdminConsole } from "./features/admin/AdminConsole";
import type { AdminBootstrap } from "./features/admin/api";

/**
 * The admin console entry. Everything console-specific lives under
 * `features/admin/` (styles in `features/admin/admin.css`, pulled in by
 * `style.css` — entries must not import CSS directly under the CSP); this
 * module only reads the server bootstrap and mounts the tree inside the
 * shared provider stack (Mantine + TanStack Query), which the strict CSP
 * requires: no component may mount outside `<Providers>`.
 */
declare global {
  interface Window {
    /** The live console root, so a second mount replaces the first instead of
     *  stacking another React tree on the same container. The jsdom suites
     *  reset `document.body` between cases and unmount through this handle. */
    __xwingAdminRoot?: ReturnType<typeof createRoot>;
  }
}

const bootstrapNode = document.getElementById("admin-bootstrap");
const adminRoot = document.getElementById("admin-root");
if (bootstrapNode?.textContent && adminRoot) {
  window.__xwingAdminRoot?.unmount();
  const root = createRoot(adminRoot);
  window.__xwingAdminRoot = root;
  root.render(
    <LazyMotion features={domAnimation} strict>
      <MotionConfig reducedMotion="user">
        <Providers>
          <AdminConsole bootstrap={JSON.parse(bootstrapNode.textContent) as AdminBootstrap} />
        </Providers>
      </MotionConfig>
    </LazyMotion>,
  );
}
