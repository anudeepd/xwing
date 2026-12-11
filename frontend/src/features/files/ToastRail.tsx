import React, { useCallback, useEffect, useRef, useState } from "react";
import { AnimatePresence } from "motion/react";
import * as m from "motion/react-m";
import { ActionIcon, Button, Loader, Tooltip } from "@mantine/core";
import { IconAlertCircle, IconCheck, IconTrash, IconUpload, IconX } from "@tabler/icons-react";
import { prefersReducedMotion } from "../../format";
import { ErrorDetails } from "../../components/ErrorDetails";
import type { PermissionDetails } from "../../components/ErrorDetails";

export interface FileToast {
  id: number;
  message: string;
  kind: "success" | "error" | "deleted" | "restored";
  duration: number;
  action?: { label: string; run: () => void };
  technical?: PermissionDetails;
}

export type DropWaitState = "preparing" | "delayed" | null;

const EASE_OUT: [number, number, number, number] = [0.16, 1, 0.3, 1];

function presenceDuration(reduced: boolean, seconds = 0.18): number {
  return reduced ? 0 : seconds;
}

function ToastView({ toast, onDismiss }: { toast: FileToast; onDismiss: () => void }): React.JSX.Element {
  const reduced = prefersReducedMotion();
  const dismissing = useRef(false);
  const [detailsOpen, setDetailsOpen] = useState(false);
  const [hovered, setHovered] = useState(false);
  const [focused, setFocused] = useState(false);
  const paused = hovered || focused || detailsOpen;
  const onDismissRef = useRef(onDismiss);
  onDismissRef.current = onDismiss;

  // Timer expiry and the action button both route through here, so a toast can
  // only start dismissing once. The exit itself belongs to AnimatePresence.
  const dismiss = useCallback((): void => {
    if (dismissing.current) return;
    dismissing.current = true;
    onDismissRef.current();
  }, []);

  // Remaining time survives pauses: each running segment subtracts what it
  // consumed, so hover/focus resume where the toast left off instead of
  // restarting its full duration.
  const remainingRef = useRef(toast.duration);
  useEffect(() => {
    if (paused) return;
    const startedAt = performance.now();
    const timer = window.setTimeout(dismiss, remainingRef.current);
    return () => {
      window.clearTimeout(timer);
      remainingRef.current = Math.max(0, remainingRef.current - (performance.now() - startedAt));
    };
  }, [toast.id, toast.duration, dismiss, paused]);

  // An error gets an alert glyph; the trash can means "deleted" and nothing else.
  const Icon = toast.kind === "error" ? IconAlertCircle : toast.kind === "deleted" ? IconTrash : IconCheck;
  return (
    <m.div
      className={`toast ${toast.kind}`}
      role={toast.kind === "error" ? "alert" : "status"}
      onMouseEnter={() => setHovered(true)}
      onMouseLeave={() => setHovered(false)}
      onFocus={() => setFocused(true)}
      onBlur={(event) => {
        if (!event.currentTarget.contains(event.relatedTarget as Node | null)) setFocused(false);
      }}
      layout
      initial={reduced ? false : { opacity: 0, y: 8 }}
      animate={{ opacity: 1, y: 0 }}
      exit={reduced ? { opacity: 1 } : { opacity: 0, y: 6 }}
      transition={{ duration: presenceDuration(reduced), ease: EASE_OUT }}
    >
      <span className="toast-icon" aria-hidden="true">
        <Icon size={14} stroke={1.8} />
      </span>
      <span className="toast-message">{toast.message}</span>
      {toast.action ? (
        <Button
          className="toast-action"
          size="compact-sm"
          variant="light"
          color="xwing"
          onClick={() => {
            dismiss();
            toast.action?.run();
          }}
        >
          {toast.action.label}
        </Button>
      ) : null}
      {toast.technical ? (
        <div style={{ gridColumn: "1 / -1" }}>
          <ErrorDetails details={toast.technical} onToggle={setDetailsOpen} />
        </div>
      ) : null}
      <span
        className="toast-timer"
        aria-hidden="true"
        style={{
          animationDuration: `${toast.duration}ms`,
          animationPlayState: paused ? "paused" : "running",
        }}
      />
    </m.div>
  );
}

export interface ToastRailProps {
  toasts: FileToast[];
  onDismissToast: (id: number) => void;
  dropWaitState: DropWaitState;
  onChooseFiles: () => void;
  onDismissDropWait: () => void;
}

/**
 * The drop-wait banner and the toast stack — two lanes of the one notify
 * rail (the upload dock is the third, rendered by the file browser inside
 * the same rail element so the three stack instead of overlapping).
 */
export function ToastRail({
  toasts,
  onDismissToast,
  dropWaitState,
  onChooseFiles,
  onDismissDropWait,
}: ToastRailProps): React.JSX.Element {
  const reduced = prefersReducedMotion();
  return (
    <>
      <AnimatePresence initial={false}>
        {dropWaitState ? (
          <m.div
            key="drop-wait"
            className={`drop-wait${dropWaitState === "delayed" ? " delayed" : ""}`}
            initial={reduced ? false : { opacity: 0, y: 10, scale: 0.97 }}
            animate={{ opacity: 1, y: 0, scale: 1 }}
            exit={reduced ? { opacity: 1 } : { opacity: 0, y: 7, scale: 0.98 }}
            transition={{ duration: presenceDuration(reduced), ease: EASE_OUT }}
          >
            {dropWaitState === "preparing" ? (
              <Loader size="xs" aria-hidden />
            ) : (
              <span aria-hidden="true">
                <IconUpload size={16} stroke={1.8} />
              </span>
            )}
            <span className="drop-wait-text" role="status" aria-live="polite">
              {dropWaitState === "preparing" ? "Preparing upload…" : "Upload hasn't started yet."}
            </span>
            {dropWaitState === "delayed" ? (
              <Button className="button" size="compact-sm" variant="default" type="button" onClick={onChooseFiles}>
                Choose files
              </Button>
            ) : null}
            <Tooltip label="Dismiss upload status" events={{ hover: true, focus: true, touch: true }}>
              <ActionIcon variant="subtle" color="gray" size="sm" type="button" aria-label="Dismiss upload status" onClick={onDismissDropWait}>
                <IconX size={14} stroke={1.8} aria-hidden />
              </ActionIcon>
            </Tooltip>
          </m.div>
        ) : null}
      </AnimatePresence>
      <div className="toast-stack">
        <AnimatePresence initial={false}>
          {toasts.map((toast) => (
            <ToastView key={toast.id} toast={toast} onDismiss={() => onDismissToast(toast.id)} />
          ))}
        </AnimatePresence>
      </div>
    </>
  );
}

export default ToastRail;
