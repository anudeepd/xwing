import { useEffect, useRef, useState } from "react";
import { createRoot, type Root } from "react-dom/client";
import * as m from "motion/react-m";
import {
  ActionIcon,
  Alert,
  AppShell,
  Box,
  Button,
  Drawer,
  Menu,
  Text,
  Tooltip,
  VisuallyHidden,
} from "@mantine/core";
import { useMediaQuery } from "@mantine/hooks";
import { notifications } from "@mantine/notifications";
import { useMutation } from "@tanstack/react-query";
import {
  IconAlertTriangle,
  IconArrowLeft,
  IconDots,
  IconDownload,
  IconLayoutSidebarLeftCollapse,
  IconLayoutSidebarLeftExpand,
  IconLock,
  IconMenu2,
  IconSearch,
} from "@tabler/icons-react";
import { AppProviders } from "./providers";
import { ThemeToggle } from "./color-scheme-switch";
import { AuthOverlay } from "./auth-overlay";
import { Logo } from "./logo";
import { ConfirmModal, MotionPress } from "./components/ui";
import { FolderFilesSidebar } from "./screens/editor/editor-aside";
import { formatBytes, prefersReducedMotion } from "./format";
import { commandHint } from "./platform";
import {
  AUTH_OVERLAY_COPY,
  AUTH_REDIRECT_EVENT,
  beginAuthRedirect,
  consumeHandover,
  dismissBootCard,
  markHandover,
  noteAuthActivity,
  startAuthIdleTimer,
} from "./shared.js";
import { drawerLeftTransition } from "./theme";
import { UploadClient, UploadError, UploadState, uploadFile } from "./upload-engine";

interface EditorBootstrap {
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
  state: {
    doc: { toString(): string; lineAt?: (pos: number) => { number: number; from: number } };
    selection?: { main: { anchor: number; head: number } };
  };
  focus(): void;
  destroy(): void;
}

interface CodeMirrorApi {
  EditorView: {
    new (options: unknown): CodeMirrorView;
    editable: { of(value: boolean): unknown };
    lineWrapping: unknown;
    updateListener: {
      of(
        listener: (update: {
          docChanged: boolean;
          selectionSet?: boolean;
          state: CodeMirrorView["state"];
        }) => void,
      ): unknown;
    };
    cspNonce: { of(value: string): unknown };
    contentAttributes: { of(value: Record<string, string>): unknown };
  };
  EditorState: { create(options: unknown): unknown; readOnly: { of(value: boolean): unknown } };
  basicSetup: unknown;
  keymap: { of(value: unknown[]): unknown };
  indentWithTab: unknown;
  HighlightStyle?: { define(styles: unknown[]): unknown };
  syntaxHighlighting?: (style: unknown) => unknown;
  tags?: Record<string, unknown> & {
    definition?: (tag: unknown) => unknown;
    special?: (tag: unknown) => unknown;
  };
  openSearchPanel?: (view: CodeMirrorView) => boolean;
  searchPanelOpen(state: unknown): boolean;
  closeSearchPanel(view: CodeMirrorView): boolean;
  langs: Record<string, (...args: unknown[]) => unknown>;
}

declare global {
  interface Window {
    CM: CodeMirrorApi;
  }
}

// Mantine closes Modals, Drawers and Menus from a capture-phase Escape
// listener registered when they mount. Record whether an overlay was open
// before that runs, so the editor's own Escape shortcut does not also leave
// the page after closing one.
let escapeOverlayAtKeydown = false;
if (typeof window !== "undefined") {
  window.addEventListener(
    "keydown",
    (event) => {
      escapeOverlayAtKeydown =
        event.key === "Escape" &&
        Boolean(
          document.querySelector('[role="menu"], .mantine-Drawer-content, .mantine-Modal-content'),
        );
    },
    true,
  );
}

const SAVE_CHUNK_BYTES = 8 * 1024 * 1024;
const SAVE_STATUS_COPY: Record<number, string> = {
  403: "You don't have permission for that.",
  404: "That file no longer exists.",
  409: "That name is already taken.",
  413: "That file is too large.",
  507: "Not enough space on the server.",
};

const LANGUAGE_LABELS: Record<string, string> = {
  py: "Python",
  js: "JavaScript",
  jsx: "JavaScript",
  ts: "TypeScript",
  tsx: "TypeScript",
  html: "HTML",
  htm: "HTML",
  css: "CSS",
  json: "JSON",
  yaml: "YAML",
  yml: "YAML",
  md: "Markdown",
  xml: "XML",
  svg: "XML",
  sql: "SQL",
  sh: "Shell",
  bash: "Shell",
  zsh: "Shell",
  toml: "TOML",
  conf: "Config",
  log: "Log",
  txt: "Text",
};

interface EditorBootstrapMeta {
  saved: string;
  eol: LineEnding;
  languageLabel: string;
  eolText: string;
}

function bootstrapMeta(boot: EditorBootstrap): EditorBootstrapMeta {
  const eol = detectEol(boot.content);
  const extension = boot.extension.toLowerCase();
  return {
    saved: normalizeEol(boot.content),
    eol,
    languageLabel:
      LANGUAGE_LABELS[extension] ?? (boot.extension ? boot.extension.toUpperCase() : "Text"),
    eolText: eolLabel(eol),
  };
}

type StatusTone = "neutral" | "pending" | "muted" | "danger";

function saveChunkBytes(boot: EditorBootstrap): number {
  const serverMax = boot.maxChunkBytes > 0 ? boot.maxChunkBytes : SAVE_CHUNK_BYTES;
  return Math.max(1, Math.min(SAVE_CHUNK_BYTES, serverMax));
}

type LineEnding = "\r\n" | "\r" | "\n";

function detectEol(text: string): LineEnding {
  const crlf = (text.match(/\r\n/g) ?? []).length;
  const lf = (text.match(/\n/g) ?? []).length - crlf;
  const cr = (text.match(/\r/g) ?? []).length - crlf;
  if (crlf > lf && crlf >= cr) return "\r\n";
  if (cr > lf && cr > crlf) return "\r";
  return "\n";
}

function eolLabel(eol: LineEnding): string {
  return eol === "\r\n" ? "CRLF" : eol === "\r" ? "CR" : "LF";
}

const normalizeEol = (text: string): string => text.replace(/\r\n?/g, "\n");

function cursorFromText(text: string, offset: number): { line: number; col: number } {
  const limit = Math.min(Math.max(offset, 0), text.length);
  let line = 1;
  let lineStart = 0;
  for (let i = 0; i < limit; i += 1) {
    if (text.charCodeAt(i) === 10) {
      line += 1;
      lineStart = i + 1;
    }
  }
  return { line, col: limit - lineStart + 1 };
}

function languageHighlighting(cm: CodeMirrorApi): unknown[] {
  if (!cm.HighlightStyle || !cm.syntaxHighlighting || !cm.tags) return [];
  // CodeMirror exposes language tags as a dynamic map keyed by tag name.
  const t = cm.tags;
  const pick = (...items: unknown[]): unknown[] => items.filter(Boolean);
  try {
    return [
      cm.syntaxHighlighting(
        cm.HighlightStyle.define([
          { tag: pick(t.comment, t.lineComment, t.blockComment), color: "var(--xw-code-comment)" },
          {
            tag: pick(
              t.propertyName,
              t.attributeName,
              t.definition ? t.definition(t.propertyName) : null,
            ),
            color: "var(--xw-code-key)",
          },
          {
            tag: pick(t.string, t.regexp, t.special ? t.special(t.string) : null),
            color: "var(--xw-code-string)",
          },
          {
            tag: pick(t.number, t.bool, t.null, t.atom, t.heading),
            color: "var(--xw-code-number)",
          },
          {
            tag: pick(t.keyword, t.operator, t.punctuation, t.variableName, t.typeName, t.tagName),
            color: "var(--xw-code-keyword)",
          },
          { tag: pick(t.heading, t.strong), color: "var(--xw-text)", fontWeight: "600" },
        ]),
      ),
    ];
  } catch {
    return [];
  }
}

function EditorApp({ boot }: { boot: EditorBootstrap }): React.JSX.Element {
  const mount = useRef<HTMLDivElement>(null);
  const moreRef = useRef<HTMLButtonElement>(null);
  const view = useRef<CodeMirrorView | null>(null);
  const closingRef = useRef(false);
  const [meta] = useState(() => bootstrapMeta(boot));
  const saved = useRef(meta.saved);
  const eol = useRef<LineEnding>(meta.eol);
  const allowLeave = useRef(false);
  const pageLeavingRef = useRef(false);
  const keyboardArrival = useRef(false);

  const [dirty, setDirty] = useState(false);
  const [status, setStatus] = useState("");
  const [confirmLeave, setConfirmLeave] = useState<string | null>(null);
  const [authOverlay, setAuthOverlay] = useState<keyof typeof AUTH_OVERLAY_COPY | null>(null);
  const [pageLeaving, setPageLeaving] = useState(false);
  const [asideOpen, setAsideOpen] = useState(true);
  const [filesDrawerOpen, setFilesDrawerOpen] = useState(false);
  const [canvasRing, setCanvasRing] = useState(false);
  const [cursor, setCursor] = useState({ line: 1, col: 1 });
  const [handover] = useState(() => consumeHandover());
  const narrow = useMediaQuery("(max-width: 47.99em)", false);
  const canEdit = boot.canWrite && !boot.truncated;
  const reduceMotion = prefersReducedMotion();
  const displayPath = boot.displayPath.startsWith("/") ? boot.displayPath : `/${boot.displayPath}`;
  const backTarget = boot.directory === "/" ? "/" : boot.directory.replace(/\/$/, "");
  const backLabel = `Back to ${backTarget}`;

  useEffect(() => {
    const onPointerDown = (): void => {
      keyboardArrival.current = false;
    };
    const onKeyDown = (event: KeyboardEvent): void => {
      if (event.key === "Tab") keyboardArrival.current = true;
    };
    window.addEventListener("pointerdown", onPointerDown, true);
    window.addEventListener("keydown", onKeyDown, true);
    return () => {
      window.removeEventListener("pointerdown", onPointerDown, true);
      window.removeEventListener("keydown", onKeyDown, true);
    };
  }, []);

  useEffect(() => {
    const onAuthRedirect = (): void => setAuthOverlay("expired");
    window.addEventListener(AUTH_REDIRECT_EVENT, onAuthRedirect);
    return () => window.removeEventListener(AUTH_REDIRECT_EVENT, onAuthRedirect);
  }, []);

  // Mount CodeMirror once. Highlight tokens resolve through CSS variables so
  // switching Light/Dark never rebuilds the view or drops undo history.
  useEffect(() => {
    const cm = window.CM;
    const language = detectLanguage(cm, boot.extension);
    const editor = new cm.EditorView({
      state: cm.EditorState.create({
        doc: boot.content,
        extensions: [
          cm.basicSetup,
          cm.keymap.of([cm.indentWithTab]),
          ...languageHighlighting(cm),
          cm.EditorView.contentAttributes.of({
            role: "textbox",
            "aria-label": `${boot.filename} contents`,
            "aria-multiline": "true",
            "aria-readonly": String(!canEdit),
          }),
          ...(boot.cspNonce ? [cm.EditorView.cspNonce.of(boot.cspNonce)] : []),
          ...language,
          ...(!canEdit ? [cm.EditorView.editable.of(false), cm.EditorState.readOnly.of(true)] : []),
          cm.EditorView.lineWrapping,
          cm.EditorView.updateListener.of((update) => {
            if (update.docChanged) {
              const text = update.state.doc.toString();
              setDirty(text !== saved.current);
            }
            if (update.docChanged || update.selectionSet) {
              const selection = update.state.selection?.main;
              if (selection) {
                if (typeof update.state.doc.lineAt === "function") {
                  const line = update.state.doc.lineAt(selection.head);
                  setCursor({ line: line.number, col: selection.head - line.from + 1 });
                } else {
                  setCursor(cursorFromText(update.state.doc.toString(), selection.head));
                }
              }
            }
          }),
        ],
      }),
      parent: mount.current,
    });
    view.current = editor;
    editor.focus();
    dismissBootCard(document, window, handover);
    return () => {
      editor.destroy();
      view.current = null;
    };
  }, []);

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

  useEffect(
    () =>
      startAuthIdleTimer({
        idleTimeoutSeconds: boot.authIdleTimeout,
        onExpire: beginAuthRedirect,
      }),
    [boot.authIdleTimeout],
  );

  const requireAuthOk = (response: Response): void => {
    if (
      response.status === 401 ||
      new URL(response.url || location.href, location.href).pathname === "/_auth/login"
    ) {
      beginAuthRedirect();
      throw new Error("authentication required");
    }
  };

  const saveError = async (response: Response): Promise<string> => {
    const mapped = SAVE_STATUS_COPY[response.status];
    try {
      const body = (await response.json()) as { detail?: string };
      return mapped ?? (body.detail || `Save failed (${response.status})`);
    } catch {
      return mapped ?? `Save failed (${response.status})`;
    }
  };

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

  interface SavePayload {
    text: string;
    content: string;
    blob: Blob;
    chunkSize: number;
  }

  const saveMutation = useMutation({
    mutationFn: async ({ content, blob, chunkSize }: SavePayload) => {
      if (blob.size <= chunkSize) {
        setStatus("Saving…");
        noteAuthActivity();
        const response = await fetch(boot.path, {
          method: "PUT",
          body: content,
          headers: {
            "Content-Type": "text/plain; charset=utf-8",
          },
        });
        requireAuthOk(response);
        if (!response.ok) throw new Error(await saveError(response));
      } else {
        setStatus("Saving… 0%");
        await saveDocument(blob);
      }
    },
    onSuccess: (_data, payload) => {
      saved.current = payload.text;
      setDirty(false);
      setStatus("Saved");
      notifications.show({
        title: "Saved",
        message: boot.filename,
        color: "green",
        autoClose: 2500,
      });
      window.setTimeout(() => setStatus(""), 2500);
    },
    onError: (error: Error) => {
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
      const message = error instanceof Error ? error.message : "Save failed";
      setStatus(message);
      notifications.show({
        title: "Save failed",
        message,
        color: "red",
        autoClose: 6000,
      });
    },
  });

  const save = (): void => {
    if (!canEdit || !view.current) return;
    const text = view.current.state.doc.toString();
    const content = eol.current === "\n" ? text : text.replace(/\n/g, eol.current);
    const blob = new Blob([content], { type: "text/plain; charset=utf-8" });
    saveMutation.mutate({ text, content, blob, chunkSize: saveChunkBytes(boot) });
  };

  const navigateAway = (href: string): void => {
    if (pageLeavingRef.current) return;
    pageLeavingRef.current = true;
    allowLeave.current = true;
    markHandover();
    setPageLeaving(true);
    window.setTimeout(() => location.assign(href), prefersReducedMotion() ? 0 : 170);
  };

  const requestLeave = (href: string): void => {
    if (dirty) setConfirmLeave(href);
    else navigateAway(href);
  };

  const leave = (): void => {
    const target = confirmLeave;
    setConfirmLeave(null);
    if (target) navigateAway(target);
  };

  const openSibling = (file: { path: string }): void => {
    setFilesDrawerOpen(false);
    requestLeave(`${file.path}?edit`);
  };

  const openFind = (): void => {
    const cm = window.CM;
    const editor = view.current!;
    if (cm.openSearchPanel) {
      cm.openSearchPanel(editor);
      requestAnimationFrame(() => {
        mount.current?.querySelector<HTMLInputElement>(".cm-panel.cm-search [main-field]")?.focus();
      });
    }
  };

  const toggleFiles = (): void => {
    if (narrow) setFilesDrawerOpen((open) => !open);
    else setAsideOpen((open) => !open);
  };

  useEffect(() => {
    const beforeUnload = (event: BeforeUnloadEvent): void => {
      if (dirty && !allowLeave.current) event.preventDefault();
    };
    const shortcut = (event: KeyboardEvent): void => {
      const wantsSave = (event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "s";
      if (wantsSave) {
        event.preventDefault();
        save();
      }
      const overlayOpen =
        escapeOverlayAtKeydown ||
        Boolean(
          document.querySelector('[role="menu"], .mantine-Drawer-content, .mantine-Modal-content'),
        );
      if (
        event.key === "Escape" &&
        !event.defaultPrevented &&
        !overlayOpen &&
        !window.CM.searchPanelOpen(view.current?.state ?? ({} as CodeMirrorView["state"])) &&
        !confirmLeave &&
        !filesDrawerOpen
      ) {
        event.preventDefault();
        requestLeave(boot.directory);
      }
    };
    const onKeydownCapture = (event: KeyboardEvent): void => {
      const cm = window.CM;
      const editor = view.current!;
      if (
        (event.ctrlKey || event.metaKey) &&
        event.key.toLowerCase() === "f" &&
        cm.searchPanelOpen(editor.state)
      ) {
        const field = mount.current?.querySelector<HTMLInputElement>(
          ".cm-panel.cm-search [main-field]",
        );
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
    const onCloseClickCapture = (event: MouseEvent): void => {
      const target = event.target;
      if (!(target instanceof Element) || !target.closest(".cm-panel.cm-search [name=close]")) {
        return;
      }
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
  }, [dirty, confirmLeave, filesDrawerOpen, boot.directory]);

  const saving = saveMutation.isPending;
  const saveFailed =
    saveMutation.isError || (status !== "" && status !== "Saved" && !status.startsWith("Saving"));
  const statusLabel = !canEdit
    ? "Read-only"
    : saveFailed
      ? status || "Save failed"
      : status.startsWith("Saving")
        ? status
        : dirty
          ? "Unsaved"
          : "Saved";
  const statusTone: StatusTone = !canEdit
    ? "muted"
    : saveFailed
      ? "danger"
      : dirty || status.startsWith("Saving")
        ? "pending"
        : "neutral";

  const sidebar = (
    <FolderFilesSidebar
      directory={boot.directory}
      currentPath={boot.path}
      onOpenFile={openSibling}
      {...(narrow ? { onClose: () => setFilesDrawerOpen(false) } : {})}
    />
  );

  return (
    <m.div
      className="editor-app"
      animate={pageLeaving ? { opacity: 0 } : { opacity: 1 }}
      transition={
        pageLeaving ? { duration: reduceMotion ? 0 : 0.16, ease: "easeOut" } : { duration: 0 }
      }
      inert={pageLeaving}
    >
      <VisuallyHidden>
        <h1 id="editor-title">{boot.filename}</h1>
      </VisuallyHidden>
      <AppShell
        header={{ height: { base: 52, sm: 58 } }}
        padding={0}
        className="xw-editor-shell"
        styles={{
          root: { background: "var(--xw-bg)", height: "100dvh" },
          header: {
            background: "var(--xw-panel)",
            borderBottom: "1px solid var(--xw-divider)",
            zIndex: 200,
          },
          main: {
            background: "var(--xw-bg)",
            height: "100dvh",
            display: "flex",
            flexDirection: "column",
            overflow: "hidden",
          },
        }}
      >
        <AppShell.Header>
          <div className="xw-editor-header">
            <div className="xw-editor-header-left">
              <span className="xw-editor-logo xw-hide-mobile">
                <Logo />
              </span>
              <Tooltip label="Toggle folder files" withArrow openDelay={400} closeDelay={100}>
                <ActionIcon
                  variant="subtle"
                  color="gray"
                  size={36}
                  className="xw-hide-mobile"
                  aria-label="Toggle folder files"
                  aria-expanded={narrow ? filesDrawerOpen : asideOpen}
                  aria-controls={narrow ? "folder-files-drawer" : "folder-files-sidebar"}
                  onClick={toggleFiles}
                >
                  {narrow ? (
                    <IconMenu2 size={16} stroke={1.6} aria-hidden />
                  ) : asideOpen ? (
                    <IconLayoutSidebarLeftCollapse size={16} stroke={1.6} aria-hidden />
                  ) : (
                    <IconLayoutSidebarLeftExpand size={16} stroke={1.6} aria-hidden />
                  )}
                </ActionIcon>
              </Tooltip>
              <span className="xw-editor-wide">
                <Tooltip label={backLabel} withArrow openDelay={400} closeDelay={100}>
                  <Button
                    component="a"
                    href={boot.directory}
                    variant="subtle"
                    color="gray"
                    size="sm"
                    h={36}
                    className="xw-editor-back"
                    leftSection={<IconArrowLeft size={15} stroke={1.6} aria-hidden />}
                    onClick={(event) => {
                      if (
                        event.metaKey ||
                        event.ctrlKey ||
                        event.shiftKey ||
                        event.altKey ||
                        event.button !== 0
                      ) {
                        return;
                      }
                      event.preventDefault();
                      requestLeave(boot.directory);
                    }}
                  >
                    Back to {backTarget}
                  </Button>
                </Tooltip>
              </span>
              <span className="xw-editor-compact">
                <Tooltip label={backLabel} withArrow openDelay={400} closeDelay={100}>
                  <ActionIcon
                    component="a"
                    href={boot.directory}
                    variant="subtle"
                    color="gray"
                    size={36}
                    aria-label={backLabel}
                    onClick={(event) => {
                      if (
                        event.metaKey ||
                        event.ctrlKey ||
                        event.shiftKey ||
                        event.altKey ||
                        event.button !== 0
                      ) {
                        return;
                      }
                      event.preventDefault();
                      requestLeave(boot.directory);
                    }}
                  >
                    <IconArrowLeft size={16} stroke={1.6} aria-hidden />
                  </ActionIcon>
                </Tooltip>
              </span>
            </div>

            <div className="xw-editor-header-center">
              <Tooltip
                label={displayPath}
                withArrow
                multiline
                maw="min(360px, calc(100vw - 24px))"
                events={{ hover: true, focus: true, touch: true }}
                openDelay={400}
                closeDelay={100}
              >
                <Text className="xw-editor-filename" truncate>
                  {boot.filename}
                </Text>
              </Tooltip>
              <span
                className="xw-status-pill"
                data-tone={statusTone}
                role="status"
                aria-live="polite"
                aria-atomic="true"
                aria-label={statusLabel}
              >
                <span className="xw-dot" aria-hidden="true" />
                <span className="xw-status-label">{statusLabel}</span>
              </span>
            </div>

            <div className="xw-editor-header-right">
              <ThemeToggle size={36} />
              <span className="xw-editor-wide">
                <Tooltip
                  label={commandHint("Find in file", "F")}
                  withArrow
                  openDelay={400}
                  closeDelay={100}
                >
                  <ActionIcon
                    variant="default"
                    size={36}
                    aria-label="Find in file"
                    aria-keyshortcuts="Control+F Meta+F"
                    className="xw-default-control"
                    onClick={openFind}
                  >
                    <IconSearch size={15} stroke={1.6} aria-hidden />
                  </ActionIcon>
                </Tooltip>
              </span>
              <span className="xw-editor-wide">
                <Tooltip label="Download file" withArrow openDelay={400} closeDelay={100}>
                  <Button
                    component="a"
                    href={boot.path}
                    download
                    variant="default"
                    size="sm"
                    h={36}
                    className="xw-default-control xw-editor-action"
                    leftSection={<IconDownload size={15} stroke={1.6} aria-hidden />}
                  >
                    Download
                  </Button>
                </Tooltip>
              </span>
              <span className="xw-editor-compact">
                <Menu position="bottom-end" width={184} withinPortal>
                  <Menu.Target>
                    <ActionIcon
                      ref={moreRef}
                      variant="default"
                      size={36}
                      aria-label="More actions"
                      className="xw-default-control"
                    >
                      <IconDots size={16} stroke={1.6} aria-hidden />
                    </ActionIcon>
                  </Menu.Target>
                  <Menu.Dropdown>
                    {narrow ? (
                      <Menu.Item
                        leftSection={
                          <IconLayoutSidebarLeftExpand size={14} stroke={1.6} aria-hidden />
                        }
                        onClick={() => setFilesDrawerOpen(true)}
                      >
                        Folder files
                      </Menu.Item>
                    ) : null}
                    <Menu.Item
                      leftSection={<IconSearch size={14} stroke={1.6} aria-hidden />}
                      onClick={openFind}
                    >
                      Find in file
                    </Menu.Item>
                    <Menu.Item
                      component="a"
                      href={boot.path}
                      download
                      leftSection={<IconDownload size={14} stroke={1.6} aria-hidden />}
                    >
                      Download
                    </Menu.Item>
                  </Menu.Dropdown>
                </Menu>
                <Tooltip
                  label="More actions"
                  target={moreRef}
                  withArrow
                  openDelay={400}
                  closeDelay={100}
                />
              </span>
              <MotionPress>
                <Tooltip
                  label={commandHint("Save changes", "S")}
                  withArrow
                  openDelay={400}
                  closeDelay={100}
                >
                  <Button
                    onClick={save}
                    disabled={!canEdit || !dirty}
                    loading={saving}
                    variant={canEdit && dirty ? "filled" : "default"}
                    color={canEdit && dirty ? "violet" : undefined}
                    size="sm"
                    h={36}
                    className={
                      canEdit && dirty ? "xw-editor-action" : "xw-default-control xw-editor-action"
                    }
                    aria-keyshortcuts="Control+S Meta+S"
                  >
                    Save
                  </Button>
                </Tooltip>
              </MotionPress>
            </div>
          </div>
        </AppShell.Header>

        <AppShell.Main>
          <div className="xw-editor-body">
            {!narrow && asideOpen ? (
              <aside
                id="folder-files-sidebar"
                className="xw-editor-sidebar"
                aria-label="Folder files"
              >
                {sidebar}
              </aside>
            ) : null}
            <div className="xw-editor-workspace">
              {(!boot.canWrite || boot.truncated) && (
                <div className="xw-editor-notices">
                  {!boot.canWrite ? (
                    <Alert
                      variant="light"
                      color="yellow"
                      radius="md"
                      icon={<IconLock size={15} aria-hidden />}
                      title="Read-only access"
                      role="status"
                      className="xw-notice"
                    >
                      Saving is disabled.
                    </Alert>
                  ) : null}
                  {boot.truncated ? (
                    <Alert
                      variant="light"
                      color="yellow"
                      radius="md"
                      icon={<IconAlertTriangle size={15} aria-hidden />}
                      title="Preview truncated"
                      role="status"
                      className="xw-notice"
                    >
                      Showing first {formatBytes(boot.previewBytes)} of{" "}
                      {formatBytes(boot.totalSize)}.
                    </Alert>
                  ) : null}
                </div>
              )}
              <Box
                id="editor-canvas"
                className="editor-canvas"
                role="region"
                aria-label={`Code editor: ${boot.filename}`}
                aria-describedby="editor-footer-hint"
                ref={mount}
                flex={1}
                mih={0}
                onFocusCapture={() => setCanvasRing(keyboardArrival.current)}
                onBlurCapture={(event) => {
                  const next = event.relatedTarget;
                  if (next instanceof Node && event.currentTarget.contains(next)) return;
                  setCanvasRing(false);
                }}
                onPointerDown={() => setCanvasRing(false)}
                style={{
                  width: "100%",
                  ...(canvasRing
                    ? { outline: "2px solid var(--xw-focus)", outlineOffset: "-2px" }
                    : {}),
                }}
              />
            </div>
          </div>

          <Box component="footer" className="xw-editor-footer">
            <Text fz={12} ff="monospace" c="var(--xw-text-muted)" truncate>
              <span className="xw-footer-path">{displayPath} · </span>
              {meta.languageLabel} ·{" "}
              <span className="xw-footer-size">{formatBytes(boot.totalSize)} · </span>
              UTF-8<span className="xw-footer-eol"> · {meta.eolText}</span>
            </Text>
            <Text
              id="editor-footer-hint"
              fz={12}
              ff="monospace"
              c="var(--xw-text-muted)"
              title={
                canEdit
                  ? `Esc closes search or leaves the editor. ${commandHint("Save", "S")}. ${commandHint("Find", "F")}.`
                  : `Esc closes search or leaves the editor. ${commandHint("Find", "F")}.`
              }
              style={{ whiteSpace: "nowrap" }}
            >
              <span className="xw-hide-mobile">
                {canEdit
                  ? `Esc leaves editor · ${commandHint("Save", "S")} · ${commandHint("Find", "F")}`
                  : `Read-only · Esc leaves editor · ${commandHint("Find", "F")}`}
              </span>
              <span className="xw-show-mobile xw-footer-esc">Esc: back</span>
            </Text>
            <Text fz={12} ff="monospace" c="var(--xw-text-muted)" style={{ whiteSpace: "nowrap" }}>
              <span>
                Ln {cursor.line}
                <span className="xw-footer-col">, Col {cursor.col}</span>
              </span>{" "}
              · {canEdit ? "Writable" : "Read-only"}
            </Text>
          </Box>
        </AppShell.Main>
      </AppShell>

      <Drawer
        id="folder-files-drawer"
        opened={filesDrawerOpen}
        onClose={() => setFilesDrawerOpen(false)}
        position="left"
        size={260}
        padding={0}
        withCloseButton={false}
        transitionProps={{
          duration: 180,
          exitDuration: 140,
          timingFunction: "ease-out",
          transition: drawerLeftTransition,
        }}
        classNames={{ content: "xw-nav-drawer" }}
      >
        <VisuallyHidden>
          <Drawer.Title>Folder files</Drawer.Title>
        </VisuallyHidden>
        {sidebar}
      </Drawer>

      <ConfirmModal
        opened={confirmLeave !== null}
        onClose={() => setConfirmLeave(null)}
        onConfirm={leave}
        title="Discard unsaved changes?"
        confirmLabel="Discard changes"
        cancelLabel="Keep editing"
        danger
      >
        This file has unsaved edits. Leave without saving?
      </ConfirmModal>

      {authOverlay && <AuthOverlay kind={authOverlay} />}
    </m.div>
  );
}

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
    conf: "nginx",
    nginx: "nginx",
  };
  const factory = cm.langs[aliases[extension] || extension];
  if (!factory) return [];
  try {
    return [factory()];
  } catch {
    return [];
  }
}

declare global {
  interface Window {
    __xwingEditorRoot?: Root;
  }
}

const node = document.getElementById("xwing-editor-bootstrap");
const rootElement = document.getElementById("xwing-editor-root");
if (node?.textContent && rootElement) {
  window.__xwingEditorRoot?.unmount();
  const root = createRoot(rootElement);
  window.__xwingEditorRoot = root;
  root.render(
    <AppProviders>
      <EditorApp boot={JSON.parse(node.textContent) as EditorBootstrap} />
    </AppProviders>,
  );
}
