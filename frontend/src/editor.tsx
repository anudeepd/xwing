import React from "react";
import { createRoot } from "react-dom/client";
import { LazyMotion, MotionConfig, domAnimation } from "motion/react";
import { Providers } from "./providers";
import { EditorWorkspace } from "./features/editor/EditorWorkspace";
import type { EditorBootstrap } from "./features/editor/EditorWorkspace";

/**
 * The code editor entry. Everything editor-specific lives under
 * `features/editor/` (styles in `features/editor/editor.css`, pulled in by
 * `style.css` — entries must not import CSS directly under the CSP); this
 * module only reads the server bootstrap and mounts the tree inside the
 * shared provider stack (Mantine + TanStack Query), which the strict CSP
 * requires: no component may mount outside `<Providers>`.
 */
declare global {
  interface Window {
    /** The live editor root, so tests can unmount the tree and exercise cleanup. */
    __xwingEditorRoot?: ReturnType<typeof createRoot>;
  }
}

const node = document.getElementById("xwing-editor-bootstrap");
const rootElement = document.getElementById("xwing-editor-root");
if (node?.textContent && rootElement) {
  window.__xwingEditorRoot?.unmount();
  const root = createRoot(rootElement);
  window.__xwingEditorRoot = root;
  root.render(
    <LazyMotion features={domAnimation} strict>
      <MotionConfig reducedMotion="user">
        <Providers>
          <EditorWorkspace boot={JSON.parse(node.textContent) as EditorBootstrap} />
        </Providers>
      </MotionConfig>
    </LazyMotion>,
  );
}
