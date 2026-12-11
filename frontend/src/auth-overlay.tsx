import React from "react";
import * as m from "motion/react-m";
import { AUTH_OVERLAY_COPY, redirectToLoginNow } from "./shared.js";
import { prefersReducedMotion } from "./format";

/**
 * The session overlay: one set of words for expiry and sign-out, shared by the
 * file browser and the editor. The admin console renders the same markup from
 * its template (that page has to show the overlay before the bundle loads), so
 * the classes here and the ones in `templates/admin.html` have to stay in step.
 * Both are styled by the `.auth-overlay*` rules in `style.css`, in light and
 * dark schemes alike — no utility classes.
 */
export function AuthOverlay({ kind }: { kind: keyof typeof AUTH_OVERLAY_COPY }): React.JSX.Element {
  const copy = AUTH_OVERLAY_COPY[kind];
  const reduced = prefersReducedMotion();
  return <m.div className="auth-overlay" role="status" aria-live="polite"
    initial={reduced ? false : { opacity: 0 }} animate={{ opacity: 1 }}>
    <div className="auth-overlay-card">
      <div className="auth-overlay-row">
        <span className="auth-pulse"><span/></span>
        <div><h2 className="auth-overlay-title">{copy.title}</h2><p className="auth-overlay-message">{copy.message}</p></div>
      </div>
      {copy.action && <button className="button" type="button" onClick={() => redirectToLoginNow()}>{copy.action}</button>}
    </div>
  </m.div>;
}
