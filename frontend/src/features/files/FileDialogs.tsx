import React, { useCallback, useEffect, useRef, useState } from "react";
import { Button, Group, Modal, Text, TextInput } from "@mantine/core";
import { useForm } from "@tanstack/react-form";
import { ErrorDetails } from "../../components/ErrorDetails";
import { useScrollLock } from "../../use-scroll-lock";
import type { FailureNotice } from "./api";

/**
 * Which destructive/textual prompt is open. `nonce` distinguishes two opens
 * of the same prompt (Rename the same file twice) so the form remounts with
 * fresh defaults instead of the values a cancelled attempt left behind.
 */
export type FileDialog =
  | { kind: "mkdir"; nonce: number }
  | { kind: "rename"; path: string; name: string; nonce: number }
  | { kind: "delete"; paths: string[]; nonce: number };

export interface FileDialogsProps {
  dialog: FileDialog | null;
  onClose: () => void;
  /**
   * Reports whether a submit is in flight, so the owner's global Escape
   * handler can swallow Escape instead of closing (or clearing the
   * selection behind) a pending dialog.
   */
  onPendingChange?: (pending: boolean) => void;
  onMkdir: (name: string) => Promise<FailureNotice | null>;
  onRename: (path: string, name: string, newName: string) => Promise<FailureNotice | null>;
  onDelete: (paths: string[]) => Promise<FailureNotice | null>;
  /** True when the action that closed the dialog queued its own focus target. */
  focusHandedOff: () => boolean;
  /** Runs when the modal's exit transition ends (pending-focus handoff). */
  onExit?: () => void;
}

function useFailureFocus(
  formRef: React.RefObject<HTMLFormElement | null>,
  confirmRef: React.RefObject<HTMLButtonElement | null>,
  error: FailureNotice | null,
  submitting: boolean,
): void {
  useEffect(() => {
    if (!error || submitting) return;
    const active = document.activeElement as (HTMLElement & { disabled?: boolean }) | null;
    if (active && formRef.current?.contains(active) && !active.disabled) return;
    confirmRef.current?.focus();
  }, [error, submitting, formRef, confirmRef]);
}

interface TextDialogProps {
  kind: "mkdir" | "rename";
  initialName: string;
  renamePath?: string;
  onClose: () => void;
  onPendingChange: (pending: boolean) => void;
  onSubmitName: (value: string) => Promise<FailureNotice | null>;
}

function TextDialog({ kind, initialName, renamePath, onClose, onPendingChange, onSubmitName }: TextDialogProps): React.JSX.Element {
  const [serverError, setServerError] = useState<FailureNotice | null>(null);
  const [submitting, setSubmitting] = useState(false);
  const submittingRef = useRef(false);
  const formRef = useRef<HTMLFormElement>(null);
  const confirmRef = useRef<HTMLButtonElement>(null);

  useEffect(() => {
    onPendingChange(submitting);
  }, [submitting, onPendingChange]);

  useFailureFocus(formRef, confirmRef, serverError, submitting);

  const validate = (raw: string): string | undefined => {
    const value = raw.trim();
    if (kind === "mkdir") {
      if (!value || value.includes("/") || value === "." || value === "..") return "Enter one valid folder name.";
    } else if (!value || value.includes("/")) {
      return "Enter one valid name.";
    }
    return undefined;
  };

  const form = useForm({
    defaultValues: { name: initialName },
    onSubmit: async ({ value }) => {
      if (submittingRef.current) return;
      const message = validate(value.name);
      if (message) {
        setServerError({ message, technical: undefined });
        return;
      }
      const trimmed = value.name.trim();
      if (kind === "rename" && trimmed === initialName) {
        onClose();
        return;
      }
      submittingRef.current = true;
      setSubmitting(true);
      setServerError(null);
      try {
        const failure = await onSubmitName(trimmed);
        if (failure) setServerError(failure);
      } finally {
        submittingRef.current = false;
        setSubmitting(false);
      }
    },
  });

  void renamePath;
  const submitLabel = submitting
    ? kind === "mkdir"
      ? "Creating…"
      : "Renaming…"
    : kind === "mkdir"
      ? "Create folder"
      : "Rename";

  return (
    <form
      ref={formRef}
      className="modal modal-form"
      onSubmit={(event) => {
        event.preventDefault();
        event.stopPropagation();
        void form.handleSubmit();
      }}
    >
      <Text id="dialog-description" className="dialog-description" size="sm" mb="md">
        {kind === "mkdir" ? "Create a folder in the current directory." : "Enter a new name. The item stays in this folder."}
      </Text>
      <form.Field
        name="name"
        validators={{
          onSubmit: ({ value }) => validate(value),
        }}
      >
        {(field) => {
          const firstError = field.state.meta.errors[0];
          const fieldMessage = typeof firstError === "string" ? firstError : undefined;
          const shown = serverError?.message ?? fieldMessage;
          return (
            <>
              <TextInput
                ref={(node) => {
                  // Mantine's Input overwrites aria-describedby when
                  // error={true}, so stamp the dialog error contract onto
                  // the <input> after Mantine's own props land (same
                  // pattern as UsersView).
                  if (!node) return;
                  if (shown) {
                    node.setAttribute("aria-describedby", "dialog-error");
                    node.setAttribute("aria-invalid", "true");
                  } else {
                    node.removeAttribute("aria-describedby");
                    node.removeAttribute("aria-invalid");
                  }
                }}
                label={kind === "mkdir" ? "Folder name" : "New name"}
                value={field.state.value}
                onChange={(event) => {
                  field.handleChange(event.target.value);
                  if (serverError) setServerError(null);
                }}
                onBlur={field.handleBlur}
                readOnly={submitting}
                autoFocus
                autoComplete="off"
                enterKeyHint="done"
                error={shown ? true : undefined}
                aria-invalid={shown ? "true" : undefined}
                aria-describedby={shown ? "dialog-error" : undefined}
              />
              {shown ? (
                <div id="dialog-error" className="dialog-error" role="alert">
                  {shown}
                  {serverError ? <ErrorDetails details={serverError.technical} /> : null}
                </div>
              ) : null}
            </>
          );
        }}
      </form.Field>
      <Group justify="flex-end" gap="sm" className="modal-actions" mt="md">
        <Button type="button" variant="default" disabled={submitting} onClick={onClose}>
          Cancel
        </Button>
        <Button ref={confirmRef} type="submit" color="xwing" disabled={submitting}>
          {submitLabel}
        </Button>
      </Group>
    </form>
  );
}

interface DeleteDialogProps {
  paths: string[];
  onClose: () => void;
  onPendingChange: (pending: boolean) => void;
  onSubmitDelete: () => Promise<FailureNotice | null>;
}

function DeleteDialog({ onClose, onPendingChange, onSubmitDelete }: DeleteDialogProps): React.JSX.Element {
  // The paths themselves are acted on by the parent's submit handler; this
  // component only needs the confirmation and its outcome.
  const [serverError, setServerError] = useState<FailureNotice | null>(null);
  const [submitting, setSubmitting] = useState(false);
  const submittingRef = useRef(false);
  const formRef = useRef<HTMLFormElement>(null);
  const confirmRef = useRef<HTMLButtonElement>(null);

  useEffect(() => {
    onPendingChange(submitting);
  }, [submitting, onPendingChange]);

  useFailureFocus(formRef, confirmRef, serverError, submitting);

  const handleSubmit = async (event: React.FormEvent): Promise<void> => {
    event.preventDefault();
    if (submittingRef.current) return;
    submittingRef.current = true;
    setSubmitting(true);
    setServerError(null);
    try {
      const failure = await onSubmitDelete();
      if (failure) setServerError(failure);
    } finally {
      submittingRef.current = false;
      setSubmitting(false);
    }
  };

  return (
    <form ref={formRef} className="modal modal-form" onSubmit={(event) => void handleSubmit(event)}>
      <Text id="dialog-description" className="dialog-description" size="sm" mb="md">
        The items will move to X-wing’s recoverable trash.
      </Text>
      {serverError ? (
        <div id="dialog-error" className="dialog-error" role="alert">
          {serverError.message}
          <ErrorDetails details={serverError.technical} />
        </div>
      ) : null}
      <Group justify="flex-end" gap="sm" className="modal-actions" mt="md">
        <Button type="button" variant="default" data-autofocus="" autoFocus disabled={submitting} onClick={onClose}>
          Cancel
        </Button>
        <Button ref={confirmRef} type="submit" color="red" disabled={submitting}>
          {submitting ? "Deleting…" : "Delete"}
        </Button>
      </Group>
    </form>
  );
}

/**
 * The three file prompts (new folder, rename, delete) as Mantine modals.
 * Text prompts run on TanStack Form with inline validation; the modal stays
 * mounted through its exit so focus can be handed to a queued row target
 * (`onExit`) instead of the trigger it opened from. There is no close X:
 * Cancel / Escape / backdrop are the exits, which also keeps the focus
 * trap's cycle on the prompt's own controls.
 */
export function FileDialogs({
  dialog,
  onClose,
  onPendingChange: notifyPendingChange,
  onMkdir,
  onRename,
  onDelete,
  focusHandedOff,
  onExit,
}: FileDialogsProps): React.JSX.Element {
  const [pending, setPending] = useState(false);
  // Latch the focus-return decision at the moment the dialog closes.
  // Evaluating !focusHandedOff() on every later render flips returnFocus
  // back to true once the handoff focus is consumed (pendingFocus cleared),
  // and Mantine's useFocusReturn then re-runs its close branch and steals
  // focus back to the opener 10ms after the row was focused.
  const returnFocusRef = useRef(true);
  const wasOpenRef = useRef(false);
  // The element to refocus on a cancel-close. Recorded at the render that
  // opens the dialog — by then the opener's own handler has focused it —
  // because Mantine's focus-return only records its target in a passive
  // effect, which a fast Escape (pressed before the dialog's autofocus
  // lands) can beat, leaving focus on <body>.
  const openerRef = useRef<Element | null>(null);
  if (dialog !== null) {
    if (!wasOpenRef.current) openerRef.current = document.activeElement;
    wasOpenRef.current = true;
    returnFocusRef.current = true;
  } else if (wasOpenRef.current) {
    wasOpenRef.current = false;
    returnFocusRef.current = !focusHandedOff();
  }
  const handleExit = useCallback(() => {
    onExit?.();
    if (returnFocusRef.current) {
      // Only reclaim focus that the closing modal actually held (or lost to
      // <body> on unmount). If the user has already moved on — e.g. opened
      // the parallel picker during this dialog's exit transition — their
      // focus wins over the stale opener.
      const active = document.activeElement;
      const modal = document.querySelector('[aria-modal="true"]');
      const focusLostOrHeld = !active || active === document.body || (modal !== null && modal.contains(active));
      const opener = openerRef.current;
      if (focusLostOrHeld && opener instanceof HTMLElement && opener.isConnected) {
        opener.focus({ preventScroll: true });
      }
    }
  }, [onExit]);
  const onPendingChange = useCallback((value: boolean) => setPending(value), []);
  useEffect(() => {
    notifyPendingChange?.(pending);
  }, [pending, notifyPendingChange]);
  // Mantine's lockScroll injects a nonce-less <style> that the CSP refuses;
  // useScrollLock locks via CSSOM instead (see use-scroll-lock.ts).
  useScrollLock(dialog !== null);
  const lastDialog = useRef<FileDialog | null>(null);
  if (dialog) lastDialog.current = dialog;
  const shown = dialog ?? lastDialog.current;

  const handleClose = useCallback(() => {
    if (pending) return;
    onClose();
  }, [pending, onClose]);

  const title = !shown
    ? ""
    : shown.kind === "mkdir"
      ? "New folder"
      : shown.kind === "rename"
        ? `Rename ${shown.name}`
        : `Delete ${shown.paths.length} item${shown.paths.length === 1 ? "" : "s"}?`;

  return (
    <Modal
      opened={dialog !== null}
      onClose={handleClose}
      title={title}
      centered
      withCloseButton={false}
      // Escape is owned by the file browser's global key handler, which
      // closes the dialog (unless a submit is pending) and nothing else.
      // Letting Mantine also handle Escape races that handler: its capture
      // listener closes the dialog, flushes the re-render, and the same
      // keypress then clears the selection behind the dialog.
      closeOnEscape={false}
      lockScroll={false}
      closeOnClickOutside={!pending}
      withinPortal
      returnFocus={returnFocusRef.current}
      onExitTransitionEnd={handleExit}
      classNames={{ content: "modal" }}
      overlayProps={{
        className: "modal-backdrop",
        onMouseDown: (event: React.MouseEvent) => {
          if (event.target === event.currentTarget) handleClose();
        },
      }}
    >
      {shown?.kind === "mkdir" ? (
        <TextDialog
          key={`mkdir-${shown.nonce}`}
          kind="mkdir"
          initialName=""
          onClose={handleClose}
          onPendingChange={onPendingChange}
          onSubmitName={onMkdir}
        />
      ) : shown?.kind === "rename" ? (
        <TextDialog
          key={`rename-${shown.nonce}`}
          kind="rename"
          initialName={shown.name}
          renamePath={shown.path}
          onClose={handleClose}
          onPendingChange={onPendingChange}
          onSubmitName={(value) => onRename(shown.path, shown.name, value)}
        />
      ) : shown?.kind === "delete" ? (
        <DeleteDialog
          key={`delete-${shown.nonce}`}
          paths={shown.paths}
          onClose={handleClose}
          onPendingChange={onPendingChange}
          onSubmitDelete={() => onDelete(shown.paths)}
        />
      ) : null}
    </Modal>
  );
}

export default FileDialogs;
