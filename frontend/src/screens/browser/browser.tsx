import type React from "react";
import { useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";
import {
  ActionIcon,
  Alert,
  AppShell,
  Box,
  Button,
  Checkbox,
  Drawer,
  Group,
  Kbd,
  Menu,
  Modal,
  Overlay,
  Paper,
  Stack,
  Text,
  TextInput,
  Tooltip,
  UnstyledButton,
  VisuallyHidden,
} from "@mantine/core";
import { useForm } from "@mantine/form";
import { useMediaQuery } from "@mantine/hooks";
import { Dropzone } from "@mantine/dropzone";
import * as m from "motion/react-m";
import {
  IconAlertTriangle,
  IconChevronDown,
  IconChevronUp,
  IconDownload,
  IconDots,
  IconExternalLink,
  IconFolderPlus,
  IconInfoCircle,
  IconPencil,
  IconSelector,
  IconTrash,
  IconUpload,
  IconX,
} from "@tabler/icons-react";
import { keepPreviousData, useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import type { RowSelectionState } from "@tanstack/react-table";

import { AppNavbar, type NavTarget } from "../../components/app-navbar";
import { AuthOverlay } from "../../auth-overlay";
import {
  ConfirmModal,
  DataTable,
  EmptyState,
  InspectorDrawer,
  MotionPress,
  type DataTableColumn,
} from "../../components/ui";
import { contentSwap } from "../../components/ui/motion";
import { formatBytes, formatFileDate, formatShortDate, prefersReducedMotion } from "../../format";
import { isMacPlatform } from "../../platform";
import { nearestSurvivor, selectionRange } from "../../selection";
import { nextSort, sortFiles } from "../../sort";
import type { SortEntry, SortKey } from "../../sort";
import { permissionNotice } from "../../permissions";
import { renameDestination } from "../../rename";
import { encodePath } from "../../types";
import type { XwingBootstrapV1, XwingFile } from "../../types";
import { collectDroppedEntries } from "../../drop-entries";
import {
  AUTH_OVERLAY_COPY,
  AUTH_REDIRECT_EVENT,
  beginAuthRedirect,
  consumeHandover,
  dismissBootCard,
  markHandover,
  startAuthActivityHeartbeat,
  startAuthIdleTimer,
} from "../../shared.js";
import { UploadManager } from "../../upload-manager";
import {
  authFetch,
  contentDispositionFilename,
  downloadBlob,
  errorFailure,
  fetchDirectory,
  responseFailure,
  Failure,
  type FailureNotice,
} from "./api";
import { addFailureToast, addToast, ErrorDetails } from "./feedback";
import { FileGlyph } from "./file-visual";
import { FileGrid } from "./file-grid";
import { BrowserHeader, BrowserMobileFilters, crumbLabel } from "./header";
import { readSort, writeSort } from "./sort-preference";
import { InspectorActions, InspectorPane, InspectorSummary } from "./inspector";
import { readView, writeView, type ViewMode } from "./view";
import { UploadBar, UploadsDrawer } from "./uploads";
import { drawerLeftTransition } from "../../theme";

const uploadManager = new UploadManager();
const AUTH_REDIRECT_DELAY_MS = 1500;
const DRAG_OVERLAY_STALE_MS = 1500;
const DROP_DELAYED_MS = 15000;
const AUTO_REFRESH_MS = 15000;
const REFRESH_FAILURE_NOTICE = 3;
const DELETE_KEYS: Record<string, true> = { Delete: true, Backspace: true };

// Mantine closes Modals, Drawers and Menus from a capture-phase Escape
// listener registered when they mount. Record whether an overlay was open
// before that runs, so Escape only dismisses the overlay and does not also
// run the browser's selection shortcuts.
let escapeOverlayAtKeydown = false;
if (typeof window !== "undefined") {
  window.addEventListener(
    "keydown",
    (event) => {
      escapeOverlayAtKeydown =
        event.key === "Escape" &&
        Boolean(
          document.querySelector(
            '[role="menu"], .mantine-Drawer-content, .mantine-Modal-content, .mantine-Popover-dropdown',
          ),
        );
    },
    true,
  );
}

type Dialog =
  | { kind: "mkdir"; error: FailureNotice | null }
  | { kind: "rename"; path: string; name: string; error: FailureNotice | null }
  | { kind: "delete"; paths: string[]; error: FailureNotice | null };

type DropWaitState = "preparing" | "delayed" | null;

interface PendingDrop {
  entries: Array<{ file: File; relativePath: string }>;
  skipped: number;
}

function nameError(value: string, subject: "folder" | "item"): string | null {
  const name = value.trim();
  if (!name || name.includes("/") || name === "." || name === "..") {
    return subject === "folder" ? "Enter one valid folder name." : "Enter one valid name.";
  }
  return null;
}

function presenceDuration(reduced: boolean, seconds = 0.18): number {
  return reduced ? 0 : seconds;
}

function FormModalHeader({ title }: { title: string }): React.JSX.Element {
  return (
    <Group justify="space-between" align="center" gap="md" wrap="nowrap" w="100%">
      <Text fz={16} fw={700} lh={1.25}>
        {title}
      </Text>
      <Kbd size="xs">Esc</Kbd>
    </Group>
  );
}

function SortHeader({
  label,
  sortKey,
  sort,
  onSort,
  align = "left",
}: {
  label: string;
  sortKey: SortKey;
  sort: SortEntry[];
  onSort: (key: SortKey) => void;
  align?: "left" | "right";
}): React.JSX.Element {
  const index = sort.findIndex((entry) => entry.key === sortKey);
  const entry = index >= 0 ? sort[index] : undefined;
  const state = entry ? (entry.direction === "asc" ? "ascending" : "descending") : "not sorted";
  const glyph = entry ? (
    entry.direction === "asc" ? (
      <IconChevronUp size={12} stroke={1.8} aria-hidden />
    ) : (
      <IconChevronDown size={12} stroke={1.8} aria-hidden />
    )
  ) : (
    <IconSelector size={12} opacity={0} aria-hidden />
  );
  const end = align === "right";
  return (
    <UnstyledButton
      onClick={() => onSort(sortKey)}
      onMouseDown={(event) => {
        if (event.detail > 1 || event.shiftKey) event.preventDefault();
      }}
      aria-label={entry ? `${label}, ${state}, priority ${index + 1}` : `${label}, not sorted`}
      w="100%"
      c={entry ? "var(--xw-text-sec)" : "var(--xw-text-muted)"}
    >
      <Group
        gap={4}
        wrap="nowrap"
        align="center"
        justify={end ? "flex-end" : "flex-start"}
        w="100%"
      >
        {label}
        {glyph}
        {entry && sort.length > 1 ? <span className="xw-sort-rank">{index + 1}</span> : null}
      </Group>
    </UnstyledButton>
  );
}

function SwitchVeil({
  active,
  label,
}: {
  active: boolean;
  label: string;
}): React.JSX.Element | null {
  if (!active) return null;
  return (
    <Overlay fixed center backgroundOpacity={0.35} zIndex={450}>
      <Paper
        className="xw-panel-surface"
        radius="md"
        px="md"
        py={8}
        role="status"
        aria-label={label}
      >
        <Group gap="xs" wrap="nowrap">
          <span className="xw-spinner-dot" aria-hidden="true" />
          <Text size="xs" fw={500}>
            {label}
          </Text>
        </Group>
      </Paper>
    </Overlay>
  );
}

function FileRowMenu({
  file,
  canRename,
  canDelete,
  onOpen,
  onRename,
  onDelete,
  onInspect,
}: {
  file: XwingFile;
  canRename: boolean;
  canDelete: boolean;
  onOpen: (file: XwingFile) => void;
  onRename: (file: XwingFile) => void;
  onDelete: (paths: string[]) => void;
  onInspect: (file: XwingFile) => void;
}): React.JSX.Element {
  const triggerRef = useRef<HTMLButtonElement>(null);
  const directoryItem = file.kind === "directory";
  return (
    <>
      <Menu position="bottom-end" width={196} withinPortal>
        <Menu.Target>
          <ActionIcon
            ref={triggerRef}
            variant="subtle"
            color="gray"
            size={28}
            aria-label={`Actions for ${file.name}`}
            onClick={(event) => event.stopPropagation()}
            onDoubleClick={(event) => event.stopPropagation()}
          >
            <IconDots size={16} stroke={1.6} aria-hidden />
          </ActionIcon>
        </Menu.Target>
        <Menu.Dropdown>
          <Menu.Item
            leftSection={
              directoryItem ? (
                <IconFolderPlus size={14} aria-hidden />
              ) : (
                <IconExternalLink size={14} aria-hidden />
              )
            }
            onClick={() => onOpen(file)}
          >
            {directoryItem ? "Open folder" : file.editable ? "Open in Editor" : "Download file"}
          </Menu.Item>
          {!directoryItem ? (
            <Menu.Item
              component="a"
              href={file.path}
              download={file.name}
              leftSection={<IconDownload size={14} aria-hidden />}
              onClick={(event: React.MouseEvent) => event.stopPropagation()}
            >
              Download
            </Menu.Item>
          ) : null}
          <Menu.Item
            leftSection={<IconInfoCircle size={14} aria-hidden />}
            onClick={() => onInspect(file)}
          >
            Details
          </Menu.Item>
          <Menu.Item
            leftSection={<IconPencil size={14} aria-hidden />}
            disabled={!canRename}
            onClick={() => onRename(file)}
          >
            Rename
          </Menu.Item>
          <Menu.Divider />
          <Menu.Item
            color="red"
            className="xw-danger-item"
            leftSection={<IconTrash size={14} aria-hidden />}
            disabled={!canDelete}
            onClick={() => onDelete([file.path])}
          >
            Move to trash
          </Menu.Item>
        </Menu.Dropdown>
      </Menu>
      <Tooltip
        label="File actions"
        target={triggerRef}
        withArrow
        openDelay={400}
        closeDelay={100}
      />
    </>
  );
}

export function BrowserApp({ initial }: { initial: XwingBootstrapV1 }): React.JSX.Element {
  const reduced = prefersReducedMotion();
  const queryClient = useQueryClient();
  const isDesktop = useMediaQuery("(min-width: 64em)", true);
  const isMobile = useMediaQuery("(max-width: 39.99em)", false);
  const narrowDesktop = useMediaQuery("(max-width: 69.99em)", false);
  const tightTable = isDesktop && narrowDesktop;

  const [path, setPath] = useState(initial.path);
  const [query, setQuery] = useState(() => new URLSearchParams(location.search).get("q") ?? "");
  const [sort, setSort] = useState<SortEntry[]>(() => readSort(initial.user.name));
  const [view, setView] = useState<ViewMode>(() => readView());
  const [rowSelection, setRowSelection] = useState<RowSelectionState>({});
  const [activeRowId, setActiveRowId] = useState<string | null>(null);
  const [inspectedPath, setInspectedPath] = useState<string | null>(null);
  const [inspectorOpen, setInspectorOpen] = useState(false);
  const [dialog, setDialog] = useState<Dialog | null>(null);
  const [zipPending, setZipPending] = useState(0);
  const [dragging, setDragging] = useState(false);
  const [dropWaitState, setDropWaitState] = useState<DropWaitState>(null);
  const [authOverlay, setAuthOverlay] = useState<keyof typeof AUTH_OVERLAY_COPY | null>(null);
  const [pageLeaving, setPageLeaving] = useState(false);
  const [refreshFailures, setRefreshFailures] = useState(0);
  const [navOpen, setNavOpen] = useState(false);
  const [uploadsOpen, setUploadsOpen] = useState(false);
  const [handover] = useState(() => consumeHandover());

  const fileInput = useRef<HTMLInputElement>(null);
  const folderInput = useRef<HTMLInputElement>(null);
  const desktopSearchInput = useRef<HTMLInputElement>(null);
  const mobileSearchInput = useRef<HTMLInputElement>(null);
  const searchInput = isMobile ? mobileSearchInput : desktopSearchInput;
  const suppressSlashUntil = useRef(0);
  const logoutForm = useRef<HTMLFormElement>(null);
  const dragDepth = useRef(0);
  const dragOverlayTimer = useRef<number | null>(null);
  const dropDelayTimer = useRef<number | null>(null);
  const autoRefreshTimer = useRef<number | null>(null);
  const completedUploads = useRef(new Set<string>());
  const pendingDrop = useRef<PendingDrop | null>(null);
  const selectionAnchor = useRef<string | null>(null);
  const deleteButtonRef = useRef<HTMLButtonElement>(null);
  const pendingFocus = useRef<
    { kind: "path"; path: string | null } | { kind: "name"; name: string } | null
  >(null);
  const refreshFailureCount = useRef(0);
  const mkdirLock = useRef(false);
  const renameLock = useRef(false);
  const deleteLock = useRef(false);

  const dialogOpen = dialog !== null;
  const paneBusy =
    dialogOpen || dragging || zipPending > 0 || authOverlay !== null || uploadManager.hasActive();
  const busyRef = useRef(paneBusy);
  busyRef.current = paneBusy;

  const listing = useQuery({
    queryKey: ["directory", path],
    queryFn: ({ signal }) => fetchDirectory(path, signal),
    ...(path === initial.path ? { initialData: initial } : {}),
    placeholderData: keepPreviousData,
    refetchInterval: () => (busyRef.current ? false : AUTO_REFRESH_MS),
  });
  const directory = listing.data ?? initial;
  const upload = useSyncExternalStore(uploadManager.subscribe, uploadManager.getSnapshot);

  const invalidateDirectory = useCallback(
    () => queryClient.invalidateQueries({ queryKey: ["directory"] }),
    [queryClient],
  );

  const mkdirMutation = useMutation({
    mutationFn: async (name: string) => {
      const target = `${directory.path === "/" ? "" : directory.path}/${encodeURIComponent(name)}/`;
      const response = await authFetch(target, { method: "MKCOL" });
      if (!response.ok) {
        const failure = await responseFailure(response);
        throw new Failure(failure.message, failure.technical);
      }
      return name;
    },
    onSuccess: () => invalidateDirectory(),
  });

  const renameMutation = useMutation({
    mutationFn: async ({ path: from, name }: { path: string; name: string }) => {
      const response = await authFetch(from, {
        method: "MOVE",
        headers: { Destination: renameDestination(from, name), Overwrite: "F" },
      });
      if (!response.ok) {
        const failure = await responseFailure(response);
        throw new Failure(failure.message, failure.technical);
      }
      return name;
    },
    onSuccess: () => invalidateDirectory(),
  });

  const deleteMutation = useMutation({
    mutationFn: async (paths: string[]) => {
      const response =
        paths.length === 1
          ? await authFetch(paths[0]!, { method: "DELETE" })
          : await authFetch("/_bulk/delete", {
              method: "POST",
              headers: { "Content-Type": "application/json" },
              body: JSON.stringify({ paths }),
            });
      if (!response.ok) {
        const failure = await responseFailure(response);
        throw new Failure(failure.message, failure.technical);
      }
      return (await response.json().catch(() => ({}))) as { transaction_id?: string };
    },
    onSuccess: () => invalidateDirectory(),
  });

  const restoreMutation = useMutation({
    mutationFn: async (transaction: string) => {
      const response = await authFetch(`/api/restore/${transaction}`, { method: "POST" });
      if (!response.ok) {
        const failure = await responseFailure(response);
        throw new Failure(failure.message, failure.technical);
      }
      return (await response.json().catch(() => ({}))) as { restored?: number };
    },
    onSuccess: () => invalidateDirectory(),
  });

  const mkdirForm = useForm({
    initialValues: { name: "" },
    validate: { name: (value: string) => nameError(value, "folder") },
  });
  const renameForm = useForm({
    initialValues: { name: "" },
    validate: { name: (value: string) => nameError(value, "item") },
  });

  const updateQuery = (value: string): void => {
    if (query === "" && value === "/" && performance.now() <= suppressSlashUntil.current) {
      suppressSlashUntil.current = 0;
      if (searchInput.current) searchInput.current.value = "";
      return;
    }
    setQuery(value);
    const url = new URL(location.href);
    if (value) url.searchParams.set("q", value);
    else url.searchParams.delete("q");
    history.replaceState(history.state, "", url);
  };

  const changeView = useCallback((next: ViewMode) => {
    setView(next);
    writeView(next);
  }, []);

  const updateSort = useCallback(
    (key: SortKey) => {
      setSort((current) => {
        const next = nextSort(current, key);
        writeSort(directory.user.name, next);
        return next;
      });
    },
    [directory.user.name],
  );

  const clearSelection = useCallback((): void => {
    selectionAnchor.current = null;
    setRowSelection({});
  }, []);

  const navigate = useCallback(
    (next: string, historyMode: "push" | "none" = "push"): void => {
      if (historyMode === "push" && next !== path) {
        history.pushState({ path: next }, "", encodePath(next));
        setQuery("");
      }
      setPath(next);
      selectionAnchor.current = null;
      setRowSelection({});
      setActiveRowId(null);
      setInspectedPath(null);
      setInspectorOpen(false);
    },
    [path],
  );

  const openDocument = (href: string, handoverTo = false): void => {
    if (pageLeaving) return;
    if (handoverTo) {
      markHandover();
      setPageLeaving(true);
    }
    location.assign(href);
  };

  useEffect(() => {
    if (!pageLeaving) return;
    const controller = new AbortController();
    window.addEventListener("pageshow", () => setPageLeaving(false), {
      signal: controller.signal,
      once: true,
    });
    const fallback = window.setTimeout(() => setPageLeaving(false), 2500);
    return () => {
      controller.abort();
      window.clearTimeout(fallback);
    };
  }, [pageLeaving]);

  const spaActivate = (event: React.MouseEvent, run: () => void): void => {
    if (event.metaKey || event.ctrlKey || event.shiftKey || event.altKey || event.button !== 0)
      return;
    event.preventDefault();
    run();
  };

  const signOut = (): void => {
    setAuthOverlay("logout");
    window.setTimeout(() => logoutForm.current?.submit(), AUTH_REDIRECT_DELAY_MS);
  };

  const files = useMemo(() => {
    const sorted = sortFiles(directory.files, sort);
    const needle = query.trim().toLowerCase();
    return needle ? sorted.filter((file) => file.name.toLowerCase().includes(needle)) : sorted;
  }, [directory.files, query, sort]);

  const totalSize = useMemo(
    () =>
      directory.files.reduce((sum, file) => sum + (file.kind === "file" ? (file.size ?? 0) : 0), 0),
    [directory.files],
  );

  const selectedPaths = useMemo(
    () => files.filter((file) => rowSelection[file.path]).map((file) => file.path),
    [files, rowSelection],
  );
  const selectedCount = selectedPaths.length;
  const selectedFile =
    selectedCount === 1 ? files.find((file) => file.path === selectedPaths[0]) : undefined;
  const notice = permissionNotice(directory.permissions);
  const inspected = useMemo(
    () =>
      inspectedPath ? (directory.files.find((file) => file.path === inspectedPath) ?? null) : null,
    [directory.files, inspectedPath],
  );
  const lastInspected = useRef<XwingFile | null>(null);
  if (inspected) lastInspected.current = inspected;
  const inspectorFile = inspected ?? lastInspected.current;
  const policyHint = notice ? "permission-notice" : undefined;
  const canRename = directory.permissions.write && directory.permissions.delete;

  useEffect(() => {
    setRowSelection((current) => {
      const present = new Set(directory.files.map((file) => file.path));
      if (selectionAnchor.current && !present.has(selectionAnchor.current)) {
        selectionAnchor.current = null;
      }
      const keys = Object.keys(current).filter((key) => present.has(key));
      if (keys.length === Object.keys(current).length) return current;
      const next: RowSelectionState = {};
      for (const key of keys) next[key] = true;
      return next;
    });
    setActiveRowId((current) =>
      current && directory.files.some((file) => file.path === current) ? current : null,
    );
    setInspectedPath((current) =>
      current && directory.files.some((file) => file.path === current) ? current : null,
    );
    setInspectorOpen((current) => (current && inspected ? current : false));
  }, [directory.files]);

  useEffect(() => {
    const pending = pendingFocus.current;
    if (dialogOpen || !pending) return;
    pendingFocus.current = null;
    const frame = requestAnimationFrame(() => {
      const rows = [...document.querySelectorAll<HTMLElement>("tbody tr[data-row-index]")];
      const match =
        pending.kind === "name"
          ? rows.find(
              (row) => row.querySelector<HTMLElement>("[data-name]")?.dataset.name === pending.name,
            )
          : pending.path
            ? rows.find(
                (row) =>
                  row.querySelector<HTMLElement>("[data-path]")?.dataset.path === pending.path,
              )
            : undefined;
      const target = match ?? rows[0];
      if (target) {
        setActiveRowId(target.querySelector<HTMLElement>("[data-path]")?.dataset.path ?? null);
        target.focus();
      }
    });
    return () => cancelAnimationFrame(frame);
  }, [listing.data, dialogOpen]);

  useEffect(() => {
    if (!listing.data) return;
    document.title = `X-wing — ${listing.data.path}`;
  }, [listing.data]);

  useEffect(() => {
    if (listing.isRefetchError) {
      refreshFailureCount.current += 1;
      if (refreshFailureCount.current >= REFRESH_FAILURE_NOTICE) {
        setRefreshFailures(refreshFailureCount.current);
      }
      return;
    }
    if (refreshFailureCount.current) {
      refreshFailureCount.current = 0;
      setRefreshFailures(0);
    }
  }, [listing.isRefetchError, listing.error]);

  const refetch = listing.refetch;
  useEffect(() => {
    const onVisibilityChange = (): void => {
      if (document.visibilityState === "visible" && !busyRef.current) void refetch();
    };
    document.addEventListener("visibilitychange", onVisibilityChange);
    return () => document.removeEventListener("visibilitychange", onVisibilityChange);
  }, [refetch]);

  useEffect(() => {
    history.replaceState({ path: initial.path }, "", location.href);
    const onPop = (): void => {
      setQuery(new URLSearchParams(location.search).get("q") ?? "");
      setPath(location.pathname);
      selectionAnchor.current = null;
      setRowSelection({});
      setActiveRowId(null);
      setInspectedPath(null);
      setInspectorOpen(false);
    };
    const onBeforeUnload = (event: BeforeUnloadEvent): void => {
      if (uploadManager.hasActive()) event.preventDefault();
    };
    window.addEventListener("popstate", onPop);
    window.addEventListener("beforeunload", onBeforeUnload);
    return () => {
      window.removeEventListener("popstate", onPop);
      window.removeEventListener("beforeunload", onBeforeUnload);
    };
  }, []);

  useEffect(() => {
    dismissBootCard(document, window, handover);
  }, [handover]);

  useEffect(() => {
    const params = new URLSearchParams(location.search);
    if (params.get("transfers") !== "1") return;
    params.delete("transfers");
    const search = params.toString();
    history.replaceState(
      history.state,
      "",
      `${location.pathname}${search ? `?${search}` : ""}${location.hash}`,
    );
    const frame = window.requestAnimationFrame(() => setUploadsOpen(true));
    return () => window.cancelAnimationFrame(frame);
  }, []);

  useEffect(() => {
    const onAuthRedirect = (): void => setAuthOverlay("expired");
    window.addEventListener(AUTH_REDIRECT_EVENT, onAuthRedirect);
    return () => window.removeEventListener(AUTH_REDIRECT_EVENT, onAuthRedirect);
  }, []);

  useEffect(() => {
    const seconds = Number.parseInt(document.body.dataset.authIdleTimeout || "0", 10);
    return startAuthIdleTimer({ idleTimeoutSeconds: seconds, onExpire: beginAuthRedirect });
  }, []);

  useEffect(() => {
    const newlyCompleted = upload.items.filter(
      (item) => item.status === "completed" && !completedUploads.current.has(item.id),
    );
    for (const item of newlyCompleted) completedUploads.current.add(item.id);
    if (!newlyCompleted.some((item) => item.destination === directory.path)) return;
    window.clearTimeout(autoRefreshTimer.current!);
    autoRefreshTimer.current = window.setTimeout(
      () => {
        autoRefreshTimer.current = null;
        void refetch();
      },
      prefersReducedMotion() ? 0 : 140,
    );
  }, [directory.path, upload.items, refetch]);

  useEffect(() => () => window.clearTimeout(autoRefreshTimer.current!), []);

  useEffect(() => {
    const hasCompleted = upload.items.some((item) => item.status === "completed");
    const hasActive = upload.items.some((item) =>
      ["queued", "preparing", "uploading", "retrying"].includes(item.status),
    );
    if (!hasCompleted || hasActive) return;
    const timer = window.setTimeout(() => uploadManager.dismissSuccessful(), 4000);
    return () => window.clearTimeout(timer);
  }, [upload.items]);

  const loading = listing.isPending || (listing.isPlaceholderData && listing.isFetching);
  const [slowLoad, setSlowLoad] = useState(false);
  useEffect(() => {
    if (!loading) {
      setSlowLoad(false);
      return;
    }
    const timer = window.setTimeout(() => setSlowLoad(true), 400);
    return () => window.clearTimeout(timer);
  }, [loading]);

  const clearDropFeedback = useCallback((): void => {
    window.clearTimeout(dragOverlayTimer.current!);
    window.clearTimeout(dropDelayTimer.current!);
    dragOverlayTimer.current = null;
    dropDelayTimer.current = null;
    dragDepth.current = 0;
    setDragging(false);
    setDropWaitState(null);
  }, []);

  const refreshDropFeedback = useCallback((): void => {
    setDragging(true);
    setDropWaitState(null);
    window.clearTimeout(dragOverlayTimer.current!);
    window.clearTimeout(dropDelayTimer.current!);
    dropDelayTimer.current = null;
    dragOverlayTimer.current = window.setTimeout(() => {
      dragOverlayTimer.current = null;
      setDragging(false);
      setDropWaitState("preparing");
      dropDelayTimer.current = window.setTimeout(() => {
        dropDelayTimer.current = null;
        setDropWaitState("delayed");
      }, DROP_DELAYED_MS);
    }, DRAG_OVERLAY_STALE_MS);
  }, []);

  useEffect(() => {
    const clearWhenHidden = (): void => {
      if (document.hidden) clearDropFeedback();
    };
    window.addEventListener("drop", clearDropFeedback);
    window.addEventListener("dragend", clearDropFeedback);
    window.addEventListener("blur", clearDropFeedback);
    document.addEventListener("visibilitychange", clearWhenHidden);
    return () => {
      window.removeEventListener("drop", clearDropFeedback);
      window.removeEventListener("dragend", clearDropFeedback);
      window.removeEventListener("blur", clearDropFeedback);
      document.removeEventListener("visibilitychange", clearWhenHidden);
      window.clearTimeout(dragOverlayTimer.current!);
      window.clearTimeout(dropDelayTimer.current!);
    };
  }, [clearDropFeedback]);

  const queueFiles = (list: FileList | File[]): void => {
    if (!directory.permissions.write) return;
    if (!list.length) {
      addToast(
        "That selection contained no files. Try again, or drag the file into the page.",
        "error",
      );
      return;
    }
    uploadManager.add(Array.from(list), directory.path, directory.upload.chunkSize);
  };

  const readDropFiles = useCallback(async (event: unknown): Promise<File[]> => {
    const typed = event as { type?: string; dataTransfer?: DataTransfer | null };
    if (typed.type !== "drop" || !typed.dataTransfer) return [];
    try {
      const result = await collectDroppedEntries(typed.dataTransfer);
      if (!result.entries.length) {
        addToast(
          result.skipped > 0
            ? "Nothing could be read from that drop. Use the upload button instead."
            : "That drop contained no files. Drag files or a folder, or use the upload button.",
          "error",
        );
        pendingDrop.current = null;
        return [];
      }
      pendingDrop.current = result;
      return result.entries.map((entry) => entry.file);
    } catch {
      pendingDrop.current = null;
      return [];
    }
  }, []);

  const queueDrop = useCallback(
    (dropped: File[]): void => {
      const drop = pendingDrop.current;
      pendingDrop.current = null;
      clearDropFeedback();
      if (!directory.permissions.write) return;
      if (drop) uploadManager.add(drop.entries, directory.path, directory.upload.chunkSize);
      else if (dropped.length)
        uploadManager.add(dropped, directory.path, directory.upload.chunkSize);
    },
    [clearDropFeedback, directory.path, directory.permissions.write, directory.upload.chunkSize],
  );

  const downloadSelection = async (paths: string[]): Promise<void> => {
    if (!paths.length) return;
    setZipPending(paths.length);
    const stopHeartbeat = startAuthActivityHeartbeat();
    try {
      const response = await authFetch("/_bulk/zip", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ paths, base: directory.path }),
      });
      if (!response.ok) {
        addFailureToast(await responseFailure(response));
        return;
      }
      downloadBlob(
        await response.blob(),
        contentDispositionFilename(response.headers.get("content-disposition")) ||
          "xwing-selection.zip",
      );
    } catch (error) {
      if (!(error instanceof Error && error.message === "authentication required")) {
        addFailureToast(errorFailure(error));
      }
    } finally {
      stopHeartbeat();
      setZipPending(0);
    }
  };

  const restoreTransaction = async (transaction: string): Promise<void> => {
    try {
      const data = await restoreMutation.mutateAsync(transaction);
      const count = data.restored ?? 0;
      addToast(
        count ? `${count} item${count === 1 ? "" : "s"} restored` : "Deleted items restored",
        "restored",
        undefined,
        10000,
      );
    } catch (error) {
      addFailureToast(errorFailure(error));
    }
  };

  const openMkdir = (): void => {
    mkdirForm.setValues({ name: "" });
    mkdirForm.clearErrors();
    setDialog({ kind: "mkdir", error: null });
  };

  const openRename = (file: XwingFile): void => {
    if (!canRename) return;
    renameForm.setValues({ name: file.name });
    renameForm.clearErrors();
    setDialog({ kind: "rename", path: file.path, name: file.name, error: null });
  };

  const openDelete = (paths: string[]): void => {
    if (!directory.permissions.delete || !paths.length) return;
    setDialog({ kind: "delete", paths, error: null });
  };

  const closeDialog = (): void => {
    if (mkdirMutation.isPending || renameMutation.isPending || deleteMutation.isPending) return;
    setDialog(null);
    mkdirForm.reset();
    renameForm.reset();
  };

  const submitMkdir = async (rawName: string): Promise<void> => {
    if (mkdirMutation.isPending || mkdirLock.current) return;
    const name = rawName.trim();
    const invalid = nameError(name, "folder");
    if (invalid) {
      mkdirForm.setFieldError("name", invalid);
      return;
    }
    mkdirLock.current = true;
    pendingFocus.current = { kind: "name", name };
    try {
      await mkdirMutation.mutateAsync(name);
    } catch (error) {
      mkdirLock.current = false;
      pendingFocus.current = null;
      setDialog((current) =>
        current?.kind === "mkdir" ? { ...current, error: errorFailure(error) } : current,
      );
      return;
    }
    mkdirLock.current = false;
    setDialog(null);
    mkdirForm.reset();
    addToast(`Created ${name}`);
  };

  const submitRename = async (rawName: string): Promise<void> => {
    const current = dialog;
    if (!current || current.kind !== "rename" || renameMutation.isPending || renameLock.current)
      return;
    const value = rawName.trim();
    const invalid = nameError(value, "item");
    if (invalid) {
      renameForm.setFieldError("name", invalid);
      return;
    }
    if (value === current.name) {
      setDialog(null);
      return;
    }
    renameLock.current = true;
    pendingFocus.current = { kind: "name", name: value };
    try {
      await renameMutation.mutateAsync({ path: current.path, name: value });
    } catch (error) {
      renameLock.current = false;
      pendingFocus.current = null;
      setDialog((state) =>
        state?.kind === "rename" ? { ...state, error: errorFailure(error) } : state,
      );
      return;
    }
    renameLock.current = false;
    setDialog(null);
    renameForm.reset();
    addToast(`Renamed to ${value}`);
  };

  const submitDelete = async (): Promise<void> => {
    const current = dialog;
    if (!current || current.kind !== "delete" || deleteMutation.isPending || deleteLock.current)
      return;
    deleteLock.current = true;
    pendingFocus.current = { kind: "path", path: nearestSurvivor(files, current.paths) };
    let transaction: string | undefined;
    try {
      const data = await deleteMutation.mutateAsync(current.paths);
      transaction = data.transaction_id;
    } catch (error) {
      deleteLock.current = false;
      pendingFocus.current = null;
      setDialog((state) =>
        state?.kind === "delete" ? { ...state, error: errorFailure(error) } : state,
      );
      return;
    }
    deleteLock.current = false;
    setDialog(null);
    clearSelection();
    setInspectedPath(null);
    setInspectorOpen(false);
    addToast(
      `${current.paths.length} item${current.paths.length === 1 ? "" : "s"} deleted`,
      "deleted",
      transaction ? { label: "Undo", run: () => void restoreTransaction(transaction!) } : undefined,
      10000,
    );
  };

  const openFile = (file: XwingFile): void => {
    if (file.kind === "directory") {
      pendingFocus.current = { kind: "path", path: null };
      void navigate(file.path);
    } else {
      openDocument(`${file.path}${file.editable ? "?edit" : ""}`, file.editable);
    }
  };

  const openDetails = (file: XwingFile): void => {
    setInspectedPath(file.path);
    setInspectorOpen(true);
  };

  const selectFile = useCallback(
    (file: XwingFile): void => {
      const selectedKeys = Object.keys(rowSelection).filter((key) => rowSelection[key]);
      if (selectedKeys.length === 1 && rowSelection[file.path]) {
        setRowSelection({});
        selectionAnchor.current = null;
        return;
      }
      selectionAnchor.current = file.path;
      setRowSelection({ [file.path]: true });
      setActiveRowId(file.path);
      setInspectedPath(file.path);
    },
    [rowSelection],
  );

  const toggleFileSelection = useCallback((file: XwingFile): void => {
    selectionAnchor.current = file.path;
    setRowSelection((current) => {
      const next = { ...current };
      if (next[file.path]) delete next[file.path];
      else next[file.path] = true;
      return next;
    });
    setActiveRowId(file.path);
    setInspectedPath(file.path);
  }, []);

  const handleRowClick = useCallback(
    (file: XwingFile, event?: React.MouseEvent): void => {
      const index = files.findIndex((candidate) => candidate.path === file.path);
      if (event?.shiftKey && index >= 0) {
        const anchor = selectionAnchor.current ?? activeRowId ?? file.path;
        const rangePaths = selectionRange(files, anchor, index);
        const next: RowSelectionState = {};
        for (const path of rangePaths) next[path] = true;
        if (event.metaKey || event.ctrlKey) {
          for (const [key, selected] of Object.entries(rowSelection)) {
            if (selected) next[key] = true;
          }
        }
        selectionAnchor.current = anchor;
        setRowSelection(next);
        setActiveRowId(file.path);
        setInspectedPath(file.path);
        return;
      }
      if (event && (event.metaKey || event.ctrlKey)) {
        toggleFileSelection(file);
        return;
      }
      selectFile(file);
    },
    [activeRowId, files, rowSelection, selectFile, toggleFileSelection],
  );

  const handleRowSelectionChange = useCallback(
    (next: RowSelectionState): void => {
      setRowSelection(next);
      const keys = Object.keys(next);
      const added = keys.find((key) => !rowSelection[key]);
      if (added) selectionAnchor.current = added;
      else if (!keys.length) selectionAnchor.current = null;
      else if (selectionAnchor.current && !next[selectionAnchor.current]) {
        selectionAnchor.current = keys[keys.length - 1] ?? null;
      }
      const focus = added ?? (keys.length ? keys[keys.length - 1]! : null);
      if (focus) {
        setInspectedPath(focus);
        setActiveRowId(focus);
      }
    },
    [rowSelection],
  );

  const handleRowRangeSelect = useCallback((next: RowSelectionState, anchorId: string): void => {
    selectionAnchor.current = anchorId;
    setRowSelection(next);
  }, []);

  const handleActiveRowChange = useCallback((id: string | null): void => {
    setActiveRowId(id);
    if (id) setInspectedPath(id);
  }, []);

  useEffect(() => {
    const suppressSlash = (event: Event): void => {
      if (performance.now() > suppressSlashUntil.current) return;
      const value =
        event.type === "keypress" ? (event as KeyboardEvent).key : (event as InputEvent).data;
      if (value !== "/") return;
      event.preventDefault();
      event.stopPropagation();
      suppressSlashUntil.current = 0;
    };
    document.addEventListener("beforeinput", suppressSlash, { capture: true });
    document.addEventListener("keypress", suppressSlash, { capture: true });
    return () => {
      document.removeEventListener("beforeinput", suppressSlash, { capture: true });
      document.removeEventListener("keypress", suppressSlash, { capture: true });
    };
  }, []);

  useEffect(() => {
    const handleGlobalKey = (event: KeyboardEvent): void => {
      if (event.defaultPrevented || event.repeat || dialogOpen || authOverlay !== null) return;
      if (escapeOverlayAtKeydown) return;
      if (
        document.querySelector('[role="menu"], .mantine-Drawer-content, .mantine-Popover-dropdown')
      )
        return;
      const target = event.target instanceof HTMLElement ? event.target : null;
      const nonTextInput =
        target instanceof HTMLInputElement &&
        [
          "checkbox",
          "radio",
          "button",
          "submit",
          "reset",
          "file",
          "image",
          "range",
          "color",
        ].includes(target.type);
      const typing =
        (Boolean(target?.matches("input, textarea, select")) && !nonTextInput) ||
        Boolean(target?.isContentEditable);
      if (
        !typing &&
        ((event.key === "/" && !event.metaKey && !event.ctrlKey && !event.altKey) ||
          ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "k"))
      ) {
        event.preventDefault();
        event.stopPropagation();
        if (event.key === "/") {
          suppressSlashUntil.current = performance.now() + 120;
          window.setTimeout(() => searchInput.current?.focus(), 0);
        } else {
          window.requestAnimationFrame(() => searchInput.current?.focus());
        }
        return;
      }
      if (
        !typing &&
        !event.altKey &&
        (event.metaKey || event.ctrlKey) &&
        event.key.toLowerCase() === "a"
      ) {
        if (files.length) {
          event.preventDefault();
          const next: RowSelectionState = {};
          for (const file of files) next[file.path] = true;
          selectionAnchor.current = files[0]?.path ?? null;
          setRowSelection(next);
          if (!activeRowId && files[0]) {
            setActiveRowId(files[0].path);
            setInspectedPath(files[0].path);
          }
        }
        return;
      }
      if (event.key === "Escape" && !typing) {
        if (selectedCount || activeRowId || inspectorOpen || inspectedPath) {
          event.preventDefault();
          clearSelection();
          setActiveRowId(null);
          setInspectedPath(null);
          setInspectorOpen(false);
        }
        return;
      }
      if (event.key === "F2" && !typing) {
        const target =
          selectedCount === 1 ? selectedFile : files.find((file) => file.path === activeRowId);
        if (target && canRename) {
          event.preventDefault();
          openRename(target);
          return;
        }
      }
      if (DELETE_KEYS[event.key] && !typing && directory.permissions.delete) {
        const paths = selectedCount ? selectedPaths : activeRowId ? [activeRowId] : [];
        if (paths.length) {
          event.preventDefault();
          openDelete(paths);
        }
      }
    };
    document.addEventListener("keydown", handleGlobalKey, { capture: true });
    return () => document.removeEventListener("keydown", handleGlobalKey, { capture: true });
  }, [
    activeRowId,
    authOverlay,
    canRename,
    clearSelection,
    dialogOpen,
    directory.permissions.delete,
    files,
    inspectedPath,
    inspectorOpen,
    selectedCount,
    selectedFile,
    selectedPaths,
    isMobile,
  ]);

  const handleTableKeyDown = (event: React.KeyboardEvent<HTMLDivElement>): void => {
    const target = event.target instanceof HTMLElement ? event.target : null;
    const row = target?.closest<HTMLElement>("tbody tr[data-row-index]");
    if (!row && !activeRowId) return;
    if (event.repeat && (DELETE_KEYS[event.key] || event.key === "F2")) {
      event.preventDefault();
      return;
    }
    const index = row ? Number(row.dataset.rowIndex) : -1;
    const file =
      Number.isFinite(index) && index >= 0
        ? files[index]
        : files.find((candidate) => candidate.path === activeRowId);
    if (!file) return;
    if (DELETE_KEYS[event.key]) {
      event.preventDefault();
      openDelete(selectedCount ? selectedPaths : [file.path]);
      return;
    }
    if (event.key === "F2") {
      event.preventDefault();
      openRename(file);
    }
  };

  const handleListDoubleClick = (event: React.MouseEvent<HTMLDivElement>): void => {
    const target = event.target instanceof HTMLElement ? event.target : null;
    if (target?.closest("input, button, a, label, [data-selection-cell], [data-actions-cell]"))
      return;
    const row = target?.closest<HTMLElement>("tbody tr[data-row-index]");
    if (!row) return;
    const index = Number(row.dataset.rowIndex);
    const file = Number.isFinite(index) ? files[index] : undefined;
    if (file) openFile(file);
  };

  const columns = useMemo<DataTableColumn<XwingFile>[]>(() => {
    const sortMeta = (key: SortKey): { ariaSort?: "ascending" | "descending" } => {
      const entry = sort.find((item) => item.key === key);
      return entry ? { ariaSort: entry.direction === "asc" ? "ascending" : "descending" } : {};
    };
    return [
      {
        id: "name",
        width: "auto",
        header: <SortHeader label="Name" sortKey="name" sort={sort} onSort={updateSort} />,
        ...sortMeta("name"),
        cell: (file) => (
          <Group gap="sm" wrap="nowrap" miw={0}>
            <FileGlyph file={file} size={16} />
            <Text
              fz={13}
              fw={500}
              c="var(--xw-text)"
              truncate
              data-path={file.path}
              data-name={file.name}
            >
              {file.name}
            </Text>
          </Group>
        ),
      },
      {
        id: "size",
        width: 104,
        align: "end",
        header: (
          <SortHeader label="Size" sortKey="size" sort={sort} onSort={updateSort} align="right" />
        ),
        ...sortMeta("size"),
        cell: (file) => (
          <Text
            fz={12}
            ff="monospace"
            c="var(--xw-text-muted)"
            ta="right"
            style={{ fontVariantNumeric: "tabular-nums" }}
          >
            {file.size === null ? "—" : formatBytes(file.size)}
          </Text>
        ),
      },
      ...(tightTable
        ? []
        : [
            {
              id: "modified",
              width: 168,
              align: "end" as const,
              header: (
                <SortHeader
                  label="Modified"
                  sortKey="modified"
                  sort={sort}
                  onSort={updateSort}
                  align="right"
                />
              ),
              ...sortMeta("modified"),
              cell: (file: XwingFile) => (
                <Text
                  fz={12}
                  ff="monospace"
                  c="var(--xw-text-muted)"
                  ta="right"
                  style={{ fontVariantNumeric: "tabular-nums" }}
                >
                  {file.modified ? formatFileDate(file.modified) : "—"}
                </Text>
              ),
            },
          ]),
    ];
  }, [sort, updateSort, tightTable]);

  const openFileMenu = (file: XwingFile): React.JSX.Element => (
    <FileRowMenu
      file={file}
      canRename={canRename}
      canDelete={directory.permissions.delete}
      onOpen={openFile}
      onRename={openRename}
      onDelete={openDelete}
      onInspect={openDetails}
    />
  );

  const emptyDescription = query.trim()
    ? `Nothing here matches “${query.trim()}”.`
    : directory.permissions.write
      ? undefined
      : directory.permissions.delete
        ? "You don't have permission to add files here."
        : "You have read-only access here.";

  const emptyAction = query.trim() ? (
    <Button variant="default" className="xw-default-control" onClick={() => updateQuery("")}>
      Clear filter
    </Button>
  ) : directory.permissions.write ? (
    <MotionPress>
      <Button
        variant="default"
        className="xw-default-control"
        leftSection={<IconUpload size={15} stroke={1.6} aria-hidden />}
        onClick={() => fileInput.current?.click()}
      >
        Upload files
      </Button>
    </MotionPress>
  ) : undefined;

  const emptyState = (
    <EmptyState
      icon={<IconFolderPlus size={20} stroke={1.6} aria-hidden />}
      title={query.trim() ? "No matches" : "This folder is empty"}
      {...(emptyDescription ? { description: emptyDescription } : {})}
      {...(emptyAction ? { action: emptyAction } : {})}
    />
  );

  const failure = listing.error ? errorFailure(listing.error) : null;
  const currentCrumb = directory.breadcrumbs[directory.breadcrumbs.length - 1];
  const folderName = crumbLabel(currentCrumb?.name ?? "", currentCrumb?.path ?? "");
  const pending = mkdirMutation.isPending || renameMutation.isPending || deleteMutation.isPending;
  const deleteDialog = dialog?.kind === "delete" ? dialog : null;
  const deleteTitle = deleteDialog
    ? `Move ${deleteDialog.paths.length} item${deleteDialog.paths.length === 1 ? "" : "s"} to trash?`
    : "Move to trash?";

  const mobileUploading = isMobile && upload.items.length > 0;
  const mobileSelectionVisible = selectedCount > 0 && !(inspectorOpen && !isDesktop);
  const selectionBar = mobileSelectionVisible ? (
    <m.div
      className={`xw-selection-bar${mobileUploading ? " xw-selection-bar--lifted" : ""}`}
      role="region"
      aria-label="Selection actions"
      initial={{ opacity: 0, y: 8, x: "-50%" }}
      animate={{ opacity: 1, y: 0, x: "-50%" }}
      transition={{ duration: presenceDuration(reduced, 0.16), ease: "easeOut" }}
    >
      <Group className="xw-selection-count" gap={8} wrap="nowrap" miw={0}>
        <Text fz={12.5} fw={600} truncate>
          {selectedCount} selected
          {!isMobile ? (
            <span className="xw-selection-detail">
              {selectedCount === 1 && selectedFile ? ` · ${selectedFile.name}` : ""}
            </span>
          ) : null}
        </Text>
      </Group>
      <Group gap={6} wrap="nowrap">
        {!isDesktop && !isMobile && selectedCount === 1 && selectedFile ? (
          <MotionPress>
            <Button
              variant="default"
              size="compact-sm"
              h={30}
              leftSection={<IconInfoCircle size={14} stroke={1.6} aria-hidden />}
              className="xw-default-control"
              onClick={() => openDetails(selectedFile)}
            >
              Details
            </Button>
          </MotionPress>
        ) : null}
        {isMobile && selectedCount === 1 && selectedFile ? (
          <Tooltip label="Details" withArrow openDelay={400} closeDelay={100}>
            <ActionIcon
              variant="default"
              size={34}
              aria-label="Details"
              className="xw-default-control xw-selection-details"
              onClick={() => openDetails(selectedFile)}
            >
              <IconInfoCircle size={15} stroke={1.6} aria-hidden />
            </ActionIcon>
          </Tooltip>
        ) : null}
        <Tooltip label="Download selection as ZIP" withArrow openDelay={400} closeDelay={100}>
          <MotionPress>
            <Button
              variant="default"
              size="compact-sm"
              h={isMobile ? 34 : 30}
              leftSection={<IconDownload size={14} stroke={1.6} aria-hidden />}
              loading={zipPending > 0}
              className="xw-default-control"
              aria-label="Download selection as ZIP"
              onClick={() => void downloadSelection(selectedPaths)}
            >
              {isMobile ? "ZIP" : "Download ZIP"}
            </Button>
          </MotionPress>
        </Tooltip>
        <MotionPress>
          <Button
            ref={deleteButtonRef}
            variant="light"
            size="compact-sm"
            h={isMobile ? 34 : 30}
            className="xw-danger-soft"
            leftSection={<IconTrash size={14} stroke={1.6} aria-hidden />}
            disabled={!directory.permissions.delete}
            aria-describedby={!directory.permissions.delete ? policyHint : undefined}
            onClick={() => openDelete(selectedPaths)}
          >
            Delete
          </Button>
        </MotionPress>
        <Tooltip
          label={`Move selected to trash (${isMacPlatform() ? "Delete or ⌫" : "Delete"})`}
          target={deleteButtonRef}
          withArrow
          openDelay={400}
          closeDelay={100}
        />
        <Tooltip label="Clear selection (Esc)" withArrow openDelay={400} closeDelay={100}>
          <ActionIcon
            variant="subtle"
            color="gray"
            size={isMobile ? 32 : 28}
            aria-label="Clear selection"
            onClick={clearSelection}
          >
            <IconX size={14} aria-hidden />
          </ActionIcon>
        </Tooltip>
      </Group>
    </m.div>
  ) : null;

  const folderSummary =
    files.length > 0 ? (
      <Group className="xw-folder-summary" justify="space-between" wrap="nowrap" gap="md">
        <Text fz={12} fw={500} c="var(--xw-text-sec)">
          {files.length} item{files.length === 1 ? "" : "s"} · {formatBytes(totalSize)} total
        </Text>
      </Group>
    ) : null;

  const onNav = (target: NavTarget, event: React.MouseEvent<HTMLElement>): void => {
    if (target === "transfers") {
      event.preventDefault();
      setNavOpen(false);
      setUploadsOpen(true);
      return;
    }
    if (target === "files") {
      spaActivate(event, () => {
        setNavOpen(false);
        void navigate("/");
      });
      return;
    }
    if (directory.admin) {
      spaActivate(event, () => {
        setNavOpen(false);
        openDocument("/admin", true);
      });
    } else {
      event.preventDefault();
    }
  };

  const logoutAndClose = (): void => {
    setUploadsOpen(false);
    signOut();
  };

  const mobileBody = (
    <Box className="xw-mobile-list" role="region" aria-label="Files">
      <BrowserMobileFilters
        breadcrumbs={directory.breadcrumbs}
        query={query}
        onQueryChange={updateQuery}
        searchRef={mobileSearchInput}
        onCrumbClick={(event, target) => spaActivate(event, () => void navigate(target))}
      />
      {notice ? (
        <Alert
          id="permission-notice"
          role="status"
          variant="light"
          color="yellow"
          icon={<IconAlertTriangle size={15} aria-hidden />}
          className="xw-notice"
          mb="sm"
        >
          {notice}
        </Alert>
      ) : null}
      {failure ? (
        <EmptyState
          icon={<IconAlertTriangle size={20} aria-hidden />}
          title="Couldn’t open this folder"
          description={failure.message}
          action={
            <Button variant="default" className="xw-default-control" onClick={() => void refetch()}>
              Retry
            </Button>
          }
        />
      ) : files.length === 0 ? (
        emptyState
      ) : (
        <Stack gap={0} className="xw-mobile-rows">
          {files.map((file) => (
            <div
              key={file.path}
              className="xw-mobile-row"
              data-path={file.path}
              data-selected={rowSelection[file.path] ? "true" : undefined}
            >
              <label
                className="xw-mobile-select"
                onClick={(event) => event.stopPropagation()}
                onDoubleClick={(event) => event.stopPropagation()}
              >
                <Checkbox
                  color="var(--xw-accent)"
                  size="sm"
                  aria-label={`Select ${file.name}`}
                  checked={Boolean(rowSelection[file.path])}
                  onChange={() => toggleFileSelection(file)}
                />
              </label>
              <UnstyledButton
                className="xw-mobile-row-main"
                aria-label={file.name}
                aria-pressed={Boolean(rowSelection[file.path])}
                onMouseDown={(event) => {
                  if (event.shiftKey || event.detail > 1) event.preventDefault();
                }}
                onClick={(event) => handleRowClick(file, event)}
                onDoubleClick={() => openFile(file)}
                onKeyDown={(event) => {
                  if (event.key === "Enter") {
                    event.preventDefault();
                    openFile(file);
                  } else if (event.key === " ") {
                    event.preventDefault();
                    toggleFileSelection(file);
                  }
                }}
              >
                <FileGlyph file={file} size={18} />
                <span className="xw-mobile-row-copy">
                  <span className="xw-mobile-row-name">{file.name}</span>
                  <span className="xw-mobile-row-meta">
                    {file.kind === "directory"
                      ? "Folder"
                      : file.size === null
                        ? "—"
                        : formatBytes(file.size)}
                    {file.modified ? ` · ${formatShortDate(file.modified)}` : ""}
                  </span>
                </span>
              </UnstyledButton>
              {openFileMenu(file)}
            </div>
          ))}
        </Stack>
      )}
      {files.length > 0 ? folderSummary : null}
    </Box>
  );

  return (
    <m.div
      className="xw-app"
      initial={false}
      animate={pageLeaving ? { opacity: 0 } : { opacity: 1 }}
      transition={
        pageLeaving
          ? { duration: presenceDuration(reduced, 0.17), ease: "easeIn" }
          : { duration: 0 }
      }
    >
      <Box
        className="xw-browser-root"
        h="100dvh"
        onDragEnter={(event) => {
          if (!directory.permissions.write) return;
          event.preventDefault();
          dragDepth.current += 1;
          refreshDropFeedback();
        }}
        onDragOver={(event) => {
          if (!directory.permissions.write) return;
          event.preventDefault();
          refreshDropFeedback();
        }}
        onDragLeave={(event) => {
          event.preventDefault();
          dragDepth.current = Math.max(0, dragDepth.current - 1);
          if (!dragDepth.current) clearDropFeedback();
        }}
      >
        <Dropzone
          onDrop={queueDrop}
          getFilesFromEvent={readDropFiles}
          disabled={!directory.permissions.write}
          activateOnClick={false}
          activateOnKeyboard={false}
          enablePointerEvents
          multiple
          p={0}
          radius={0}
          bd="none"
          bg="transparent"
          h="100%"
          styles={{ inner: { userSelect: "text" } }}
        >
          <AppShell
            layout="alt"
            header={{ height: { base: 52, sm: 60 } }}
            navbar={{ width: 220, breakpoint: "md", collapsed: { mobile: true, desktop: false } }}
            aside={{
              width: 300,
              breakpoint: "md",
              collapsed: { mobile: true, desktop: inspected === null },
            }}
            padding={0}
            h="100dvh"
            className="xw-browser-shell"
            styles={{
              root: { background: "var(--xw-bg)", height: "100dvh" },
              header: {
                background: "var(--xw-panel)",
                borderBottom: "1px solid var(--xw-divider)",
                marginInlineEnd: 0,
                zIndex: 200,
              },
              navbar: {
                background: "var(--xw-panel)",
                borderRight: "1px solid var(--xw-divider)",
                zIndex: 200,
              },
              aside: {
                background: "var(--xw-panel)",
                borderLeft: "1px solid var(--xw-divider)",
                top: 60,
                height: "calc(100dvh - 60px)",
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
              <BrowserHeader
                breadcrumbs={directory.breadcrumbs}
                folderName={folderName}
                query={query}
                onQueryChange={updateQuery}
                searchRef={desktopSearchInput}
                view={view}
                onViewChange={changeView}
                onNewFolder={openMkdir}
                onUploadFiles={() => fileInput.current?.click()}
                onUploadFolder={() => folderInput.current?.click()}
                canWrite={directory.permissions.write}
                policyHint={policyHint}
                navOpen={navOpen}
                onToggleNav={() => setNavOpen((current) => !current)}
                onCrumbClick={(event, target) => spaActivate(event, () => void navigate(target))}
              />
            </AppShell.Header>

            <AppShell.Navbar p={0} aria-label="Files navigation">
              <AppNavbar
                userName={directory.user.name}
                authenticated={directory.user.authenticated}
                isAdmin={Boolean(directory.admin)}
                active="files"
                storage={directory.storage}
                transfersCount={upload.items.length}
                onNavigate={onNav}
                onSignOut={logoutAndClose}
              />
            </AppShell.Navbar>

            <AppShell.Aside p={0} aria-label="File details">
              <Box className="xw-inspector-rail">
                {inspected ? (
                  <m.div key={inspected.path} {...contentSwap} style={{ height: "100%" }}>
                    <InspectorPane
                      file={inspected}
                      permissions={directory.permissions}
                      canRename={canRename}
                      canDelete={directory.permissions.delete}
                      policyHint={policyHint}
                      onOpen={openFile}
                      onRename={openRename}
                      onDelete={openDelete}
                      onClose={() => {
                        setInspectedPath(null);
                        setInspectorOpen(false);
                      }}
                    />
                  </m.div>
                ) : null}
              </Box>
            </AppShell.Aside>

            <AppShell.Main>
              <VisuallyHidden>
                <h1>{folderName}</h1>
              </VisuallyHidden>
              <form ref={logoutForm} id="logout-form" method="post" action="/_auth/logout" hidden />
              <input
                ref={fileInput}
                type="file"
                multiple
                hidden
                onChange={(event) => {
                  clearDropFeedback();
                  if (event.target.files) queueFiles(event.target.files);
                  event.currentTarget.value = "";
                }}
              />
              <input
                ref={folderInput}
                type="file"
                multiple
                hidden
                {...({ webkitdirectory: "" } as React.InputHTMLAttributes<HTMLInputElement>)}
                onChange={(event) => {
                  clearDropFeedback();
                  if (event.target.files) queueFiles(event.target.files);
                  event.currentTarget.value = "";
                }}
              />

              {isMobile ? (
                <Box
                  className={`xw-mobile-scroll${mobileSelectionVisible ? " xw-mobile-scroll--selection" : ""}${
                    mobileUploading ? " xw-mobile-scroll--uploading" : ""
                  }${mobileUploading && mobileSelectionVisible ? " xw-mobile-scroll--both-bars" : ""}`}
                  flex={1}
                  miw={0}
                >
                  {mobileBody}
                </Box>
              ) : (
                <Box className="xw-center-scroll" flex={1} miw={0} style={{ overflowY: "auto" }}>
                  <Stack gap="md" p={24} className="xw-center-listing">
                    {notice ? (
                      <Alert
                        id="permission-notice"
                        role="status"
                        variant="light"
                        color="yellow"
                        icon={<IconAlertTriangle size={15} aria-hidden />}
                        className="xw-notice"
                      >
                        {notice}
                      </Alert>
                    ) : null}
                    <Box id="file-list" tabIndex={-1}>
                      <m.div key={`${directory.path}:${view}`} {...contentSwap}>
                        {failure ? (
                          <Paper className="xw-panel-surface" radius="md" p="xl">
                            <Stack align="center" justify="center" gap="xs" role="alert">
                              <Text fw={600}>Couldn’t open this folder</Text>
                              <Text size="sm" c="var(--xw-text-muted)">
                                {failure.message}
                              </Text>
                              <ErrorDetails details={failure.technical} />
                              <Button
                                variant="default"
                                className="xw-default-control"
                                mt="xs"
                                onClick={() => void refetch()}
                              >
                                Retry
                              </Button>
                            </Stack>
                          </Paper>
                        ) : view === "grid" ? (
                          <FileGrid
                            files={files}
                            rowSelection={rowSelection}
                            onSelect={handleRowClick}
                            onToggleSelect={toggleFileSelection}
                            onOpen={openFile}
                            onRename={openRename}
                            canRename={canRename}
                            emptyState={emptyState}
                          />
                        ) : (
                          <Paper className="xw-table-card" radius={12} p={0}>
                            <Box
                              className="xw-admin-table"
                              onKeyDown={handleTableKeyDown}
                              onDoubleClick={handleListDoubleClick}
                            >
                              <DataTable
                                label="Files"
                                data={files}
                                columns={columns}
                                getRowId={(file) => file.path}
                                enableRowSelection
                                rowSelection={rowSelection}
                                onRowSelectionChange={handleRowSelectionChange}
                                selectionLabel={(file) => `Select ${file.name}`}
                                onRowRangeSelect={handleRowRangeSelect}
                                selectionAnchorId={selectionAnchor.current}
                                activeRowId={activeRowId}
                                onActiveRowChange={handleActiveRowChange}
                                virtualized={files.length > 100}
                                maxHeight="calc(100dvh - 252px)"
                                headTone="panel"
                                onRowClick={handleRowClick}
                                onRowOpen={openFile}
                                rowMenu={openFileMenu}
                                emptyState={emptyState}
                              />
                            </Box>
                            {folderSummary ? (
                              <Box className="xw-table-card-foot">{folderSummary}</Box>
                            ) : null}
                          </Paper>
                        )}
                      </m.div>
                    </Box>
                    {view === "grid" ? folderSummary : null}
                    {upload.items.length > 0 ? (
                      <UploadBar
                        snapshot={upload}
                        onRetry={(id) => uploadManager.retry(id)}
                        onCancel={(id) => uploadManager.cancel(id)}
                      />
                    ) : null}
                    {refreshFailures >= REFRESH_FAILURE_NOTICE ? (
                      <Text size="xs" c="var(--xw-text-muted)" role="status">
                        Couldn't refresh — retrying
                      </Text>
                    ) : null}
                  </Stack>
                </Box>
              )}
            </AppShell.Main>
          </AppShell>

          {selectionBar}

          {isMobile && upload.items.length > 0 ? (
            <UploadBar
              snapshot={upload}
              variant="mobile"
              onRetry={(id) => uploadManager.retry(id)}
              onCancel={(id) => uploadManager.cancel(id)}
            />
          ) : null}

          <SwitchVeil active={slowLoad && loading} label="Switching…" />

          {dragging && directory.permissions.write ? (
            <Overlay fixed backgroundOpacity={0.75} color="var(--xw-bg)" zIndex={450} pe="none">
              <Box className="xw-drop-target">
                <Stack align="center" justify="center" h="100%" gap="xs">
                  <IconUpload size={26} stroke={1.6} color="var(--xw-accent-text)" aria-hidden />
                  <Text fz={16} fw={700}>
                    Drop files anywhere to upload
                  </Text>
                  <Text fz={12} c="var(--xw-text-muted)">
                    Upload to {directory.path}
                  </Text>
                </Stack>
              </Box>
            </Overlay>
          ) : null}

          {dropWaitState ? (
            <Box className="xw-drop-wait">
              <Paper className="xw-panel-surface" radius="md" p="xs">
                <Group gap="xs" wrap="nowrap">
                  {dropWaitState === "preparing" ? (
                    <span className="xw-spinner-dot" aria-hidden="true" />
                  ) : (
                    <IconAlertTriangle size={14} color="var(--xw-warning-text)" aria-hidden />
                  )}
                  <Text size="xs" fw={600} role="status" aria-live="polite">
                    {dropWaitState === "preparing"
                      ? "Preparing upload…"
                      : "Upload hasn't started yet."}
                  </Text>
                  {dropWaitState === "delayed" ? (
                    <Button
                      size="compact-xs"
                      variant="default"
                      className="xw-default-control"
                      onClick={() => fileInput.current?.click()}
                    >
                      Choose files
                    </Button>
                  ) : null}
                  <ActionIcon
                    size="sm"
                    variant="subtle"
                    color="gray"
                    aria-label="Dismiss upload status"
                    onClick={clearDropFeedback}
                  >
                    <IconX size={14} aria-hidden />
                  </ActionIcon>
                </Group>
              </Paper>
            </Box>
          ) : null}

          {zipPending > 0 ? (
            <Overlay
              fixed
              center
              backgroundOpacity={0.45}
              zIndex={600}
              role="status"
              aria-live="polite"
            >
              <Paper className="xw-panel-surface" radius="md" p="md">
                <Group gap="sm" wrap="nowrap">
                  <span className="xw-spinner-dot" aria-hidden="true" />
                  <Text size="sm" fw={600}>
                    Zipping {zipPending} file{zipPending === 1 ? "" : "s"}…
                  </Text>
                </Group>
              </Paper>
            </Overlay>
          ) : null}

          <Drawer
            opened={navOpen}
            onClose={() => setNavOpen(false)}
            position="left"
            size={240}
            padding={0}
            withCloseButton={false}
            transitionProps={{
              duration: 180,
              exitDuration: 140,
              timingFunction: "ease-out",
              transition: drawerLeftTransition,
            }}
            hiddenFrom="md"
            classNames={{ content: "xw-nav-drawer" }}
          >
            <VisuallyHidden>
              <Drawer.Title>Files navigation</Drawer.Title>
            </VisuallyHidden>
            <AppNavbar
              userName={directory.user.name}
              authenticated={directory.user.authenticated}
              isAdmin={Boolean(directory.admin)}
              active="files"
              storage={directory.storage}
              transfersCount={upload.items.length}
              onNavigate={onNav}
              onSignOut={logoutAndClose}
              onClose={() => setNavOpen(false)}
            />
          </Drawer>

          <UploadsDrawer
            opened={uploadsOpen}
            onClose={() => setUploadsOpen(false)}
            snapshot={upload}
            onRetry={(id) => uploadManager.retry(id)}
            onCancel={(id) => uploadManager.cancel(id)}
            onClearFinished={() => uploadManager.dismissCompleted()}
            canWrite={directory.permissions.write}
            onUploadFiles={() => fileInput.current?.click()}
            onUploadFolder={() => folderInput.current?.click()}
            onParallelChange={(value) => uploadManager.setParallel(value)}
          />

          {!isDesktop ? (
            <InspectorDrawer
              opened={inspectorOpen && inspected !== null}
              onClose={() => {
                setInspectorOpen(false);
                setInspectedPath(null);
              }}
              title="Details"
              {...(inspectorFile ? { subtitle: inspectorFile.path } : {})}
            >
              {inspectorFile ? (
                <m.div key={inspectorFile.path} {...contentSwap}>
                  <Stack gap="md">
                    <InspectorSummary file={inspectorFile} permissions={directory.permissions} />
                    <div className="xw-inspector-actions">
                      <InspectorActions
                        file={inspectorFile}
                        canRename={canRename}
                        canDelete={directory.permissions.delete}
                        policyHint={policyHint}
                        onOpen={openFile}
                        onRename={openRename}
                        onDelete={openDelete}
                      />
                    </div>
                  </Stack>
                </m.div>
              ) : null}
            </InspectorDrawer>
          ) : null}

          <Modal
            opened={dialog?.kind === "mkdir"}
            onClose={closeDialog}
            title={<FormModalHeader title="New folder" />}
            withCloseButton={false}
            classNames={{ content: "xw-modal-surface" }}
          >
            <form
              aria-label="New folder"
              onSubmit={mkdirForm.onSubmit((values) => void submitMkdir(values.name))}
              noValidate
            >
              <Stack gap="md">
                <TextInput
                  name="name"
                  label="Folder name"
                  required
                  autoComplete="off"
                  spellCheck={false}
                  data-autofocus
                  disabled={pending}
                  radius="md"
                  {...mkdirForm.getInputProps("name")}
                />
                {dialog?.kind === "mkdir" && dialog.error ? (
                  <Alert className="xw-danger-alert" color="red" variant="light" role="alert">
                    <Text size="sm">{dialog.error.message}</Text>
                    <ErrorDetails details={dialog.error.technical} />
                  </Alert>
                ) : null}
                <Group justify="flex-end" gap="xs">
                  <MotionPress>
                    <Button
                      variant="default"
                      className="xw-default-control"
                      disabled={pending}
                      onClick={closeDialog}
                    >
                      Cancel
                    </Button>
                  </MotionPress>
                  <MotionPress>
                    <Button type="submit" loading={mkdirMutation.isPending}>
                      Create folder
                    </Button>
                  </MotionPress>
                </Group>
              </Stack>
            </form>
          </Modal>

          <Modal
            opened={dialog?.kind === "rename"}
            onClose={closeDialog}
            title={<FormModalHeader title="Rename item" />}
            withCloseButton={false}
            classNames={{ content: "xw-modal-surface" }}
          >
            <form
              aria-label="Rename item"
              onSubmit={renameForm.onSubmit((values) => void submitRename(values.name))}
              noValidate
            >
              <Stack gap="md">
                <TextInput
                  name="name"
                  label="New filename"
                  required
                  autoComplete="off"
                  spellCheck={false}
                  data-autofocus
                  disabled={pending}
                  radius="md"
                  {...renameForm.getInputProps("name")}
                />
                {dialog?.kind === "rename" && dialog.error ? (
                  <Alert className="xw-danger-alert" color="red" variant="light" role="alert">
                    <Text size="sm">{dialog.error.message}</Text>
                    <ErrorDetails details={dialog.error.technical} />
                  </Alert>
                ) : null}
                <Group justify="flex-end" gap="xs">
                  <MotionPress>
                    <Button
                      variant="default"
                      className="xw-default-control"
                      disabled={pending}
                      onClick={closeDialog}
                    >
                      Cancel
                    </Button>
                  </MotionPress>
                  <MotionPress>
                    <Button type="submit" loading={renameMutation.isPending}>
                      Rename
                    </Button>
                  </MotionPress>
                </Group>
              </Stack>
            </form>
          </Modal>

          <ConfirmModal
            opened={deleteDialog !== null}
            onClose={closeDialog}
            onConfirm={() => void submitDelete()}
            title={deleteTitle}
            confirmLabel="Move to trash"
            danger
            loading={deleteMutation.isPending}
          >
            {deleteDialog?.error ? (
              <Alert className="xw-danger-alert" color="red" variant="light" role="alert">
                <Text size="sm">{deleteDialog.error.message}</Text>
                <ErrorDetails details={deleteDialog.error.technical} />
              </Alert>
            ) : (
              "Items are moved to recoverable trash and can be restored by an administrator."
            )}
          </ConfirmModal>

          {authOverlay ? <AuthOverlay kind={authOverlay} /> : null}
        </Dropzone>
      </Box>
    </m.div>
  );
}
