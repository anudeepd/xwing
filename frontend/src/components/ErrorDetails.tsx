import type React from "react";

/**
 * Permission diagnostics shared by the file browser, the editor, and the
 * admin console. The server sends these only to the browser / error page;
 * they stay collapsed until the reader asks (`<details>`), so a toast or a
 * dialog never has to make room for them.
 *
 * The shapes mirror `assets/templates/error.html`, which renders the same
 * fields server-side with the `.error-details` classes in `style.css`.
 */

interface BasePermissionNode {
  role: string;
  path: string;
  requires: string[];
}

export type PermissionNode =
  | (BasePermissionNode & { exists: false })
  | (BasePermissionNode & {
      exists: true;
      kind: string;
      owner: string;
      group: string;
      mode: string;
      symbolic: string;
      access: { read: boolean; write: boolean; execute: boolean };
    });

export interface PermissionDetails {
  operation: string;
  requirement: string;
  reason: string;
  process: { user: string; group: string; groups?: string[] };
  nodes: PermissionNode[];
}

export interface FailureNotice {
  message: string;
  technical: PermissionDetails | undefined;
}

export interface ErrorDetailsProps {
  details?: PermissionDetails | undefined;
  /** Fired when the reader opens or closes the disclosure (e.g. to pause a toast timer). */
  onToggle?: (open: boolean) => void;
}

export function ErrorDetails({ details, onToggle }: ErrorDetailsProps): React.JSX.Element | null {
  if (!details) return null;
  return (
    <details
      className="error-details"
      onToggle={(event) => onToggle?.(event.currentTarget.open)}
    >
      <summary>Technical details</summary>
      <div className="error-details-body">
        <dl>
          <dt>Operation</dt>
          <dd>{details.operation}</dd>
          <dt>Requirement</dt>
          <dd>{details.requirement}</dd>
          <dt>Why</dt>
          <dd>{details.reason}</dd>
          <dt>xwing process</dt>
          <dd>
            {details.process.user} · {details.process.group}
          </dd>
        </dl>
        {details.nodes.map((node) => (
          <section className="error-detail-node" key={`${node.role}-${node.path}`}>
            <strong>
              {node.role} · <code>{node.path}</code>
            </strong>
            {node.exists ? (
              <dl>
                <dt>Owner</dt>
                <dd>{node.owner}</dd>
                <dt>Group</dt>
                <dd>{node.group}</dd>
                <dt>Mode</dt>
                <dd>
                  <code>{node.mode}</code> {node.symbolic}
                </dd>
                <dt>Requires</dt>
                <dd>{node.requires.join(" + ") || "none"}</dd>
                <dt>xwing access</dt>
                <dd>
                  read {node.access.read ? "yes" : "no"} · write{" "}
                  {node.access.write ? "yes" : "no"} · execute{" "}
                  {node.access.execute ? "yes" : "no"}
                </dd>
              </dl>
            ) : (
              <p>Missing</p>
            )}
          </section>
        ))}
      </div>
    </details>
  );
}

export default ErrorDetails;
