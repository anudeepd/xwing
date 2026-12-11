import React, { useCallback, useEffect, useRef, useState } from "react";
import { useMutation } from "@tanstack/react-query";
import { AnimatePresence } from "motion/react";
import * as m from "motion/react-m";
import {
  ActionIcon,
  Alert,
  Badge,
  Button,
  Group,
  Modal,
  Text,
  Tooltip,
  useComputedColorScheme,
} from "@mantine/core";
import { IconAlertTriangle, IconArrowLeft, IconDeviceFloppy, IconDownload } from "@tabler/icons-react";
import { AuthOverlay } from "../../auth-overlay";
import { AppHeader } from "../../components/AppHeader";
import { formatBytes, prefersReducedMotion } from "../../format";
import {
  AUTH_OVERLAY_COPY,
  AUTH_REDIRECT_EVENT,
  beginAuthRedirect,
  consumeHandover,
  dismissBootCard,
  markHandover,
  noteAuthActivity,
  startAuthIdleTimer,
} from "../../shared.js";
import { UploadClient, UploadError, UploadState, uploadFile } from "../../upload-engine";
import { useScrollLock } from "../../use-scroll-lock";

export interface EditorBootstrap {
  path: string;
  directory: string;
  filename: string;
  displayPath: string;
  extension: string;
  content: string;
  truncated: boolean;
  totalSize: number;
  previewBytes: number;
  user: { name: string; authenticated: boolean };
  canWrite: boolean;
  maxChunkBytes: number;
  cspNonce: string;
  authIdleTimeout: number;
}

interface CodeMirrorView {
  state: { doc: { toString(): string } };
  focus(): void;
  destroy(): void;
  dispatch?(spec: { effects?: unknown }): void;
}

interface CodeMirrorCompartment {
  of(extension: unknown): unknown;
  reconfigure(extension: unknown): unknown;
}

interface CodeMirrorApi {
  EditorView: {
    new (options: unknown): CodeMirrorView;
    editable: { of(value: boolean): unknown };
    lineWrapping: unknown;
    updateListener: { of(listener: (update: { docChanged: boolean; state: CodeMirrorView["state"] }) => void): unknown };
    cspNonce: { of(value: string): unknown };
    contentAttributes: { of(value: Record<string, string>): unknown };
  };
  EditorState: { create(options: unknown): unknown; readOnly: { of(value: boolean): unknown } };
  basicSetup: unknown;
  keymap: { of(value: unknown[]): unknown };
  indentWithTab: unknown;
  oneDark: unknown;
  /** Optional: the legacy bundle shape has no Compartment, and the editor
   *  then falls back to mounting the theme extension directly. */
  Compartment?: new () => CodeMirrorCompartment;
  searchPanelOpen(state: unknown): boolean;
  closeSearchPanel(view: CodeMirrorView): boolean;
  langs: Record<string, (...args: unknown[]) => unknown>;
}

declare global {
  interface Window {
    CM: CodeMirrorApi;
  }
}

const AUTH_REDIRECT_DELAY_MS = 1500;

// Saves that fit in one chunk go out as a single PUT. Larger saves go through
// the shared resumable upload engine (see `saveDocument`), which chunks at this
// size and retries only the bytes the server has not accepted yet.
const SAVE_CHUNK_BYTES = 8 * 1024 * 1024;
const SAVE_STATUS_COPY: Record<number, string> = {
  403: "You don't have permission for that.",
  404: "That file no longer exists.",
  409: "That name is already taken.",
  413: "That file is too large.",
  507: "Not enough space on the server.",
};

const PAGE_ENTER_SECONDS = 0.34;
const LEAVING_OPACITY_SECONDS = 0.15;
const LEAVING_MOVE_SECONDS = 0.17;
const SURFACE_ENTER_SECONDS = 0.18;
const SURFACE_EXIT_SECONDS = 0.16;
const XW_EASE: [number, number, number, number] = [0.16, 1, 0.3, 1];
const XW_EXIT_EASE: [number, number, number, number] = [0.4, 0, 1, 1];

function saveChunkBytes(boot: EditorBootstrap): number {
  const serverMax = boot.maxChunkBytes > 0 ? boot.maxChunkBytes : SAVE_CHUNK_BYTES;
  return Math.max(1, Math.min(SAVE_CHUNK_BYTES, serverMax));
}

/**
 * CodeMirror folds every line ending to `\n` while a document is open, so the
 * ending the file arrived with is read once and written back on save. Without
 * this a CRLF file saved from the editor came back with every line changed.
 */
type LineEnding = "\r\n" | "\r" | "\n";
function detectEol(text: string): LineEnding {
  // Plain counts, no lookbehind: older Safari rejects `(?<!…)` while parsing the
  // whole bundle, which would take the editor down with it.
  const crlf = (text.match(/\r\n/g) ?? []).length;
  const lf = (text.match(/\n/g) ?? []).length - crlf;
  const cr = (text.match(/\r/g) ?? []).length - crlf;
  if (crlf > lf && crlf >= cr) return "\r\n";
  if (cr > lf && cr > crlf) return "\r";
  return "\n";
}
const normalizeEol = (text: string): string => text.replace(/\r\n?/g, "\n");

function detectLanguage(cm: CodeMirrorApi, extension: string): unknown[] {
  const aliases: Record<string, string> = {
    py: "python",
    js: "javascript",
    jsx: "javascript",
    ts: "javascript",
    tsx: "javascript",
    html: "html",
    htm: "html",
    css: "css",
    json: "json",
    yaml: "yaml",
    yml: "yaml",
    md: "markdown",
    xml: "xml",
    svg: "xml",
    sql: "sql",
    sh: "shell",
    bash: "shell",
    zsh: "shell",
    toml: "toml",
    dockerfile: "dockerfile",
    nginx: "nginx",
  };
  const factory = cm.langs[aliases[extension] ?? extension];
  if (!factory) return [];
  try {
    return [factory()];
  } catch {
    return [];
  }
}

export function EditorWorkspace({ boot }: { boot: EditorBootstrap }): React.JSX.Element {
  const mount = useRef<HTMLDivElement>(null);
  const view = useRef<CodeMirrorView | null>(null);
  const closingRef = useRef(false);
  const logoutForm = useRef<HTMLFormElement>(null);
  const saved = useRef(normalizeEol(boot.content));
  const eol = useRef<LineEnding>(detectEol(boot.content));
  const allowLeave = useRef(false);
  const themeCompartment = useRef<CodeMirrorCompartment | null>(null);
  const [dirty, setDirty] = useState(false);
  const [status, setStatus] = useState("");
  const [confirmLeave, setConfirmLeave] = useState<string | null>(null);
  const [authOverlay, setAuthOverlay] = useState<keyof typeof AUTH_OVERLAY_COPY | null>(null);
  const [pageLeaving, setPageLeaving] = useState(false);
  // Arriving from the file browser: no cold-load wait, and the entrance matches
  // the 170ms the browser spent leaving.
  const [handover] = useState(() => consumeHandover());
  const canEdit = boot.canWrite && !boot.truncated;
  const reduceMotion = prefersReducedMotion();
  const computedColorScheme = useComputedColorScheme("dark");
  // Mantine's lockScroll injects a nonce-less <style> that the CSP refuses;
  // useScrollLock locks via CSSOM instead (see use-scroll-lock.ts).
  useScrollLock(confirmLeave !== null);
  const previousScheme = useRef(computedColorScheme);
  const lastConfirmLeave = useRef<string | null>(null);
  if (confirmLeave) lastConfirmLeave.current = confirmLeave;

  function requireAuthOk(response: Response): void {
    if (response.status === 401 || new URL(response.url ?? location.href, location.href).pathname === "/_auth/login") {
      beginAuthRedirect();
      throw new Error("authentication required");
    }
  }

  const saveError = async (response: Response): Promise<string> => {
    const mapped = SAVE_STATUS_COPY[response.status];
    try {
      const body = (await response.json()) as { detail?: string };
      return mapped ?? (body.detail || `Save failed (${response.status})`);
    } catch {
      return mapped ?? `Save failed (${response.status})`;
    }
  };

  /**
   * Save a large document through the upload engine: `init` -> verified
   * chunks -> `complete`, which replaces the file atomically. A failed request
   * retries from whatever the server already holds instead of resending the
   * whole document, and a DLP scan shows as "waiting for server" rather than a
   * killed save.
   */
  const saveDocument = async (blob: Blob): Promise<void> => {
    const client = new UploadClient({});
    await uploadFile({
      client,
      file: blob,
      filename: boot.filename,
      destDir: boot.directory,
      chunkSize: saveChunkBytes(boot),
      callbacks: {
        onProgress: (committed: number, total: number) => {
          noteAuthActivity();
          setStatus(`Saving… ${Math.round((committed / total) * 100)}%`);
        },
        onState: (state: string) => {
          noteAuthActivity();
          if (state === UploadState.PROCESSING) setStatus("Saving… waiting for server");
        },
      },
    });
  };

  const saveMutation = useMutation({
    mutationFn: async (): Promise<string> => {
      // `save` only runs the mutation while an editor view is mounted.
      const text = view.current!.state.doc.toString();
      const content = eol.current === "\n" ? text : text.replace(/\n/g, eol.current);
      // Blob slices are lazy views: chunking never copies the whole document,
      // unlike one giant request body that must fully buffer before sending.
      const blob = new Blob([content], { type: "text/plain; charset=utf-8" });
      if (blob.size <= saveChunkBytes(boot)) {
        setStatus("Saving…");
        noteAuthActivity();
        const response = await fetch(boot.path, {
          method: "PUT",
          body: content,
          headers: { "Content-Type": "text/plain; charset=utf-8" },
        });
        requireAuthOk(response);
        if (!response.ok) throw new Error(await saveError(response));
      } else {
        setStatus("Saving… 0%");
        await saveDocument(blob);
      }
      return text;
    },
    onSuccess: (text) => {
      saved.current = text;
      setDirty(view.current ? view.current.state.doc.toString() !== text : false);
      setStatus("Saved");
      window.setTimeout(() => setStatus(""), 2500);
    },
    onError: (error) => {
      const authRequired =
        error instanceof UploadError &&
        (error.status === 401 ||
          error.code === "BAD_RESPONSE" ||
          error.code === "AUTH_REQUIRED" ||
          (error.status === 403 && /authentication required/i.test(error.message)));
      if (authRequired) {
        beginAuthRedirect();
        setStatus("Sign-in required");
        return;
      }
      setStatus(error instanceof Error ? error.message : "Save failed");
    },
  });

  const save = useCallback(async (): Promise<void> => {
    if (!canEdit || !view.current || saveMutation.isPending) return;
    await saveMutation.mutateAsync().catch(() => undefined);
    // The mutation callbacks own the status line ("Saved", the mapped error,
    // "Sign-in required"); a rejected save needs no second surface here.
  }, [canEdit, saveMutation]);

  function navigateAway(href: string): void {
    allowLeave.current = true;
    markHandover();
    setPageLeaving(true);
    window.setTimeout(() => location.assign(href), prefersReducedMotion() ? 0 : 170);
  }

  function requestLeave(href: string): void {
    if (allowLeave.current) return;
    if (dirty) setConfirmLeave(href);
    else navigateAway(href);
  }

  function leave(): void {
    // The discard form stays mounted (and clickable) through the modal's
    // exit transition, after Escape has already cleared the target; a late
    // submit then has nothing to leave for. A second submit while the
    // first leave is in motion must not navigate twice either.
    if (!confirmLeave || allowLeave.current) return;
    const target = confirmLeave;
    allowLeave.current = true;
    if (target === "__logout__") {
      setAuthOverlay("logout");
      window.setTimeout(() => logoutForm.current?.submit(), AUTH_REDIRECT_DELAY_MS);
    } else {
      navigateAway(target);
    }
  }

  function closeSearchPanelAnimated(): boolean {
    const cm = window.CM;
    const editor = view.current;
    if (!editor || closingRef.current || !cm.searchPanelOpen(editor.state)) return false;
    closingRef.current = true;
    const panel = mount.current?.querySelector(".cm-panel.cm-search");
    if (panel && !prefersReducedMotion()) {
      panel.classList.add("closing");
      window.setTimeout(() => {
        cm.closeSearchPanel(editor);
        closingRef.current = false;
      }, 160);
    } else {
      cm.closeSearchPanel(editor);
      closingRef.current = false;
    }
    return true;
  }

  // A 401, a rejected upload or the idle timer all announce through one event,
  // so the editor shows the same overlay the file browser does.
  useEffect(() => {
    const onAuthRedirect = (): void => setAuthOverlay("expired");
    window.addEventListener(AUTH_REDIRECT_EVENT, onAuthRedirect);
    return () => window.removeEventListener(AUTH_REDIRECT_EVENT, onAuthRedirect);
  }, []);

  useEffect(() => {
    const cm = window.CM;
    const language = detectLanguage(cm, boot.extension);
    // Live light/dark switching: when the bundle offers a Compartment, the
    // theme lives behind it and the effect below reconfigures it in place.
    // Without one (the legacy mock shape), mount the theme directly.
    let themeExtension: unknown;
    let compartment: CodeMirrorCompartment | null = null;
    if (cm.Compartment) {
      try {
        compartment = new cm.Compartment();
        themeExtension = compartment.of(computedColorScheme === "dark" ? cm.oneDark : []);
      } catch {
        compartment = null;
        themeExtension = computedColorScheme === "dark" ? [cm.oneDark] : [];
      }
    } else {
      themeExtension = computedColorScheme === "dark" ? [cm.oneDark] : [];
    }
    themeCompartment.current = compartment;
    const editor = new cm.EditorView({
      state: cm.EditorState.create({
        doc: boot.content,
        extensions: [
          cm.basicSetup,
          cm.keymap.of([cm.indentWithTab]),
          themeExtension,
          cm.EditorView.contentAttributes.of({ "aria-label": `${boot.filename} contents` }),
          ...(boot.cspNonce ? [cm.EditorView.cspNonce.of(boot.cspNonce)] : []),
          ...language,
          ...(!canEdit ? [cm.EditorView.editable.of(false), cm.EditorState.readOnly.of(true)] : []),
          cm.EditorView.lineWrapping,
          cm.EditorView.updateListener.of((update) => {
            if (update.docChanged) setDirty(update.state.doc.toString() !== saved.current);
          }),
        ],
      }),
      parent: mount.current,
    });
    view.current = editor;
    editor.focus();
    // The shell is on screen, so the boot card can fade out under it.
    dismissBootCard(document, window, handover);
    return () => {
      editor.destroy();
      view.current = null;
      themeCompartment.current = null;
    };
    // The editor is created once from the bootstrap; colour-scheme changes
    // after that go through the Compartment effect below.
  }, []);

  // Reconfigure the mounted theme when the resolved scheme flips, so the
  // editor follows Light/Dark (including System) without losing its place.
  useEffect(() => {
    if (computedColorScheme === previousScheme.current) return;
    previousScheme.current = computedColorScheme;
    const compartment = themeCompartment.current;
    const editor = view.current;
    if (!compartment || !editor || typeof editor.dispatch !== "function") return;
    editor.dispatch({
      effects: compartment.reconfigure(computedColorScheme === "dark" ? window.CM.oneDark : []),
    });
  }, [computedColorScheme]);

  useEffect(
    () =>
      startAuthIdleTimer({
        idleTimeoutSeconds: boot.authIdleTimeout,
        onExpire: beginAuthRedirect,
      }),
    [boot.authIdleTimeout],
  );

  useEffect(() => {
    const beforeUnload = (event: BeforeUnloadEvent) => {
      if (dirty && !allowLeave.current) event.preventDefault();
    };
    const shortcut = (event: KeyboardEvent) => {
      let wantsSave = false;
      if (event.ctrlKey) wantsSave = event.key.toLowerCase() === "s";
      else if (event.metaKey) wantsSave = event.key.toLowerCase() === "s";
      if (wantsSave) {
        event.preventDefault();
        void save();
      }
      if (
        event.key === "Escape"
        && !event.defaultPrevented
        && !window.CM.searchPanelOpen(view.current?.state)
        // An open header menu owns this Escape and closes itself; this
        // handler registered first, so without the check it would also
        // treat the press as "leave the editor" underneath the menu. The
        // target check covers the press landing inside the menu even if
        // the menu has already unmounted by the time this handler runs.
        && (confirmLeave || (!document.querySelector('[role="menu"], #account-menu')
          && !(event.target instanceof Element && event.target.closest('[role="menu"], #account-menu'))))
      ) {
        // One Escape owner: with the discard dialog open, Escape cancels it
        // (Keep editing) and nothing else. The Modal's own closeOnEscape is
        // disabled below so this handler cannot race Mantine's capture
        // listener, close the dialog, and then treat the same keypress as a
        // fresh "leave the editor" that instantly reopens it.
        event.preventDefault();
        if (confirmLeave) {
          setConfirmLeave(null);
        } else {
          requestLeave(boot.directory);
        }
      }
    };
    const onKeydownCapture = (event: KeyboardEvent) => {
      const cm = window.CM;
      // Registered in the same commit that creates the editor and removed
      // in its cleanup, so a live view is guaranteed while this runs.
      const editor = view.current!;
      if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "f" && cm.searchPanelOpen(editor.state)) {
        const field = mount.current?.querySelector<HTMLInputElement>(".cm-panel.cm-search [main-field]");
        if (field) {
          event.preventDefault();
          event.stopPropagation();
          field.focus();
          field.select();
        }
        return;
      }
      if (event.key === "Escape" && closeSearchPanelAnimated()) {
        event.preventDefault();
        event.stopPropagation();
      }
    };
    const onCloseClickCapture = (event: MouseEvent) => {
      const target = event.target;
      if (!(target instanceof Element) || !target.closest(".cm-panel.cm-search [name=close]")) return;
      if (closeSearchPanelAnimated()) {
        event.preventDefault();
        event.stopPropagation();
      }
    };
    window.addEventListener("beforeunload", beforeUnload);
    document.addEventListener("keydown", shortcut);
    document.addEventListener("keydown", onKeydownCapture, true);
    document.addEventListener("click", onCloseClickCapture, true);
    return () => {
      window.removeEventListener("beforeunload", beforeUnload);
      document.removeEventListener("keydown", shortcut);
      document.removeEventListener("keydown", onKeydownCapture, true);
      document.removeEventListener("click", onCloseClickCapture, true);
    };
  }, [dirty, confirmLeave, pageLeaving, save, boot.directory]);

  const shownLeave = confirmLeave ?? lastConfirmLeave.current;
  const hasNotices = !boot.canWrite || boot.truncated;
  // The visual status keeps the per-chunk `Saving… N%` progress, but the
  // polite live region below only announces phase changes so screen
  // readers are not flooded on every 8MB chunk.
  const announcedStatus = !status
    ? dirty
      ? "Unsaved changes"
      : ""
    : /^Saving… \d+%$/.test(status)
      ? "Saving…"
      : status;

  return (
    <m.div
      className={`editor-app${hasNotices ? " editor-app-with-notices" : ""}${pageLeaving ? " page-leaving" : ""}`}
      initial={reduceMotion ? false : { opacity: 0, y: 6 }}
      animate={pageLeaving ? { opacity: 0, y: -5 } : { opacity: 1, y: 0 }}
      transition={
        pageLeaving
          ? {
              opacity: { duration: reduceMotion ? 0 : LEAVING_OPACITY_SECONDS, ease: XW_EXIT_EASE },
              y: { duration: reduceMotion ? 0 : LEAVING_MOVE_SECONDS, ease: XW_EXIT_EASE },
            }
          : { duration: reduceMotion ? 0 : handover ? LEAVING_MOVE_SECONDS : PAGE_ENTER_SECONDS, ease: XW_EASE }
      }
    >
      {/* The editor's view heading; the visible file name sits in the header. */}
      <h1 id="editor-title" className="sr-only">
        {boot.filename}
      </h1>
      <AppHeader
        context="EDITOR"
        user={boot.user}
        currentPage="editor"
        onBrandClick={(event) => {
          if (event.metaKey || event.ctrlKey || event.shiftKey || event.altKey || event.button !== 0) return;
          event.preventDefault();
          requestLeave("/");
        }}
        leftControls={
          <Tooltip label="Back to files" position="bottom" events={{ hover: true, focus: true, touch: true }}>
            <ActionIcon
              className="editor-back"
              variant="default"
              aria-label="Back to files"
              onClick={() => requestLeave(boot.directory)}
            >
              <IconArrowLeft size={16} stroke={1.8} aria-hidden />
            </ActionIcon>
          </Tooltip>
        }
        center={
          <div className="editor-heading">
            <strong className="editor-filename">
              {boot.filename}
              {dirty ? <span className="unsaved-dot" aria-hidden="true" /> : null}
            </strong>
            <span className="editor-status">
              {status || (dirty ? "Unsaved changes" : boot.displayPath)}
            </span>
            <span className="sr-only" role="status" aria-live="polite">
              {announcedStatus}
            </span>
          </div>
        }
        actions={
          <>
            <Badge className="editor-lang-badge" variant="light" color="gray">
              {boot.extension || "TXT"}
            </Badge>
            <Tooltip label="Download" position="bottom" events={{ hover: true, focus: true, touch: false }}>
              <Button
                component="a"
                href={boot.path}
                download
                variant="default"
                className="editor-download"
                aria-label="Download"
                leftSection={<IconDownload size={16} stroke={1.8} aria-hidden />}
              >
                <span className="editor-download-label">Download</span>
              </Button>
            </Tooltip>
            <Tooltip label="Save (Ctrl+S)" position="bottom" events={{ hover: true, focus: true, touch: true }}>
              <Button
                color="xwing"
                className="editor-save-button"
                disabled={!canEdit || !dirty || saveMutation.isPending}
                loading={saveMutation.isPending}
                leftSection={<IconDeviceFloppy size={16} stroke={1.8} aria-hidden />}
                onClick={() => void save()}
              >
                Save
              </Button>
            </Tooltip>
          </>
        }
        onSignOut={(event) => {
          event.preventDefault();
          if (dirty) {
            setConfirmLeave("__logout__");
          } else {
            setAuthOverlay("logout");
            const form = event.currentTarget;
            window.setTimeout(() => form.submit(), AUTH_REDIRECT_DELAY_MS);
          }
        }}
        logoutFormRef={logoutForm}
      />

      <AnimatePresence>
        {hasNotices ? (
          <m.div
            key="notices"
            className="editor-notices"
            initial={reduceMotion ? false : { opacity: 0, y: 8 }}
            animate={{ opacity: 1, y: 0 }}
            exit={
              reduceMotion
                ? { opacity: 0 }
                : { opacity: 0, y: 7, transition: { duration: SURFACE_EXIT_SECONDS, ease: "easeIn" } }
            }
            transition={{ duration: reduceMotion ? 0 : SURFACE_ENTER_SECONDS, ease: XW_EASE }}
          >
            {!boot.canWrite ? (
              <Alert
                className="readonly-notice"
                color="yellow"
                variant="light"
                icon={<IconAlertTriangle size={16} stroke={1.8} aria-hidden />}
              >
                Read-only access. Saving changes is disabled.
              </Alert>
            ) : null}
            {boot.truncated ? (
              <Alert
                className="readonly-notice"
                color="yellow"
                variant="light"
                icon={<IconAlertTriangle size={16} stroke={1.8} aria-hidden />}
              >
                Showing first {formatBytes(boot.previewBytes)} of {formatBytes(boot.totalSize)}. File too large to
                edit here — use{" "}
                <a className="editor-download-link" href={boot.path} download>
                  Download
                </a>{" "}
                for the full file.
              </Alert>
            ) : null}
          </m.div>
        ) : null}
      </AnimatePresence>

      <main className="editor-body" aria-labelledby="editor-title">
        <div id="editor-canvas" className="editor-canvas" ref={mount} />
      </main>

      <Modal
        opened={confirmLeave !== null}
        onClose={() => setConfirmLeave(null)}
        withCloseButton={false}
        closeOnEscape={false}
        lockScroll={false}
        centered
        title={<span id="discard-title">Discard unsaved changes?</span>}
      >
        {shownLeave ? (
          <form
            className="modal"
            onSubmit={(event) => {
              event.preventDefault();
              leave();
            }}
          >
            <Text id="discard-description" size="sm" c="dimmed">
              This file has unsaved edits. Leave without saving?
            </Text>
            <Group justify="flex-end" gap="sm" className="modal-actions">
              <Button
                type="button"
                variant="default"
                data-autofocus=""
                autoFocus
                onClick={() => setConfirmLeave(null)}
              >
                Keep editing
              </Button>
              <Button type="submit" color="red" className="button danger">
                Discard changes
              </Button>
            </Group>
          </form>
        ) : null}
      </Modal>

      {authOverlay ? <AuthOverlay kind={authOverlay} /> : null}
    </m.div>
  );
}

export default EditorWorkspace;
