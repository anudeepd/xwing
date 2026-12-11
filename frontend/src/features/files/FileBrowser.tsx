import React, { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { AnimatePresence } from "motion/react";
import * as m from "motion/react-m";
import {
  ActionIcon,
  Alert,
  Anchor,
  Badge,
  Breadcrumbs,
  Button,
  Group,
  Loader,
  Paper,
  Popover,
  Text,
  TextInput,
  Tooltip,
} from "@mantine/core";
import {
  IconCheck,
  IconChevronDown,
  IconDownload,
  IconFolderPlus,
  IconFolderUp,
  IconSearch,
  IconTrash,
  IconUpload,
  IconX,
} from "@tabler/icons-react";
import { formatBytes, prefersReducedMotion } from "../../format";
import { nearestSurvivor, selectionRange } from "../../selection";
import { nextSort, normalizeSortPreference, sortFiles } from "../../sort";
import type { SortEntry, SortKey } from "../../sort";
import { permissionNotice } from "../../permissions";
import { renameDestination } from "../../rename";
import { encodePath } from "../../types";
import type { Parallelism, XwingBootstrapV1, XwingFile } from "../../types";
import { collectDroppedEntries } from "../../drop-entries.js";
import {
  AUTH_REDIRECT_EVENT,
  beginAuthRedirect,
  consumeHandover,
  dismissBootCard,
  markHandover,
  startAuthIdleTimer,
} from "../../shared.js";
import { AuthOverlay } from "../../auth-overlay";
import { AppHeader } from "../../components/AppHeader";
import {
  deleteRequest,
  downloadZipRequest,
  errorFailure,
  fetchDirectory,
  mkdirRequest,
  renameRequest,
  restoreRequest,
} from "./api";
import type { FailureNotice } from "./api";
import { uploadManager, useUploadSnapshot } from "./upload-store";
import { FileTable } from "./FileTable";
import type { PendingFocusTarget } from "./FileTable";
import { FileDialogs } from "./FileDialogs";
import type { FileDialog } from "./FileDialogs";
import { ToastRail } from "./ToastRail";
import type { DropWaitState, FileToast } from "./ToastRail";
import { UploadDock } from "./UploadDock";

/**
 * Where keyboard focus should land once the listing it targets is on screen.
 * Queued rather than applied immediately: focusing straight after a state
 * update races React's commit, so the query would run against the previous
 * directory's rows.
 */
type PendingFocus = PendingFocusTarget;

const FIRST_ROW: PendingFocus = { kind: "path", path: null, fallbackToFirst: true };

const PARALLEL_VALUES: Parallelism[] = [1, 2, 4, 8];
const AUTH_REDIRECT_DELAY_MS = 1500;
const SORT_STORAGE_VERSION = "v2";
const DRAG_OVERLAY_STALE_MS = 1500;
const DROP_DELAYED_MS = 15000;
const AUTO_REFRESH_MS = 15000;
const REFRESH_FAILURE_NOTICE = 3;
const DELETE_KEYS: Record<string, true> = { Delete: true, Backspace: true };
const EASE_OUT: [number, number, number, number] = [0.16, 1, 0.3, 1];
const LIST_LEAVE_MS = 130;
const SLOW_LOAD_MS = 400;

function sortStorageKey(user: string): string {
  return `xwing.sort.${SORT_STORAGE_VERSION}.${user}`;
}

/** The server calls the root crumb "Home"; the UI shows it as "workspace". */
function crumbLabel(name: string): string {
  return name === "Home" || !name ? "workspace" : name;
}

function presenceDuration(reduced: boolean, seconds = 0.18): number {
  return reduced ? 0 : seconds;
}

function readSort(user: string): SortEntry[] {
  try {
    return normalizeSortPreference(JSON.parse(localStorage.getItem(sortStorageKey(user)) || "null") as unknown);
  } catch {
    return normalizeSortPreference(null);
  }
}

/** Focus a row now. Only for actions that leave the listing untouched. */
function focusFileRow(path: string): void {
  window.requestAnimationFrame(() => {
    const rows = Array.from(document.querySelectorAll<HTMLElement>(".file-row"));
    const row = rows.find((candidate) => candidate.dataset.path === path) ?? document.getElementById("file-list");
    row?.focus();
  });
}

function TransitionVeil({ active, label }: { active: boolean; label: string }): React.JSX.Element | null {
  const reduced = prefersReducedMotion();
  return (
    <AnimatePresence>
      {active ? (
        <m.div
          key="veil"
          className="transition-veil"
          role="status"
          aria-label={label}
          initial={reduced ? false : { opacity: 0 }}
          animate={{ opacity: 1 }}
          exit={{ opacity: 0 }}
          transition={{ duration: presenceDuration(reduced) }}
        >
          <m.div
            className="transition-veil-pill"
            initial={reduced ? false : { opacity: 0, y: 8 }}
            animate={{ opacity: 1, y: 0 }}
            exit={{ opacity: 0, y: 6 }}
          >
            <span className="transition-veil-spinner" aria-hidden="true" />
            <span>{label}</span>
          </m.div>
        </m.div>
      ) : null}
    </AnimatePresence>
  );
}

interface NavError {
  path: string;
  /** How the failed load was travelling, so a retry travels the same way. */
  historyMode: "push" | "none";
  failure: FailureNotice;
}

export function FileBrowser({ initial }: { initial: XwingBootstrapV1 }): React.JSX.Element {
  const reduced = prefersReducedMotion();
  const queryClient = useQueryClient();
  const [currentPath, setCurrentPath] = useState(initial.path);
  const [navError, setNavError] = useState<NavError | null>(null);
  const [isNavigating, setIsNavigating] = useState(false);
  const [selected, setSelected] = useState<Set<string>>(() => new Set());
  const [lastSelected, setLastSelected] = useState<string | null>(null);
  // Roving tabindex: exactly one row is a tab stop, so a keyboard user tabs
  // into the list once and moves with arrows/Home/End.
  const [rovingPath, setRovingPath] = useState<string | null>(null);
  const [sort, setSort] = useState<SortEntry[]>(() => readSort(initial.user.name));
  // The filter lives in the URL, so a filtered listing is shareable and the
  // back button restores it along with the folder.
  const [query, setQueryText] = useState(() => new URLSearchParams(location.search).get("q") ?? "");
  const [refreshFailures, setRefreshFailures] = useState(0);
  const [parallelOpen, setParallelOpen] = useState(false);
  const [dialog, setDialog] = useState<FileDialog | null>(null);
  const [dialogPending, setDialogPending] = useState(false);
  const [toasts, setToasts] = useState<FileToast[]>([]);
  // One row-actions menu open at a time; a path that leaves the listing
  // simply matches no row, so stale values close themselves.
  const [actionsPath, setActionsPath] = useState<string | null>(null);
  const [actionsAnchor, setActionsAnchor] = useState<{ x: number; y: number } | null>(null);
  const [zipPending, setZipPending] = useState(0);
  const [dragging, setDragging] = useState(false);
  const [dropWaitState, setDropWaitState] = useState<DropWaitState>(null);
  const [arrivingNames, setArrivingNames] = useState<Set<string>>(() => new Set());
  const [pageLeaving, setPageLeaving] = useState(false);
  const [listLeaving, setListLeaving] = useState(false);
  const [slowLoad, setSlowLoad] = useState(false);
  const [handover] = useState(() => consumeHandover());
  const [authOverlay, setAuthOverlay] = useState<"expired" | "logout" | null>(null);

  const fileInput = useRef<HTMLInputElement>(null);
  const folderInput = useRef<HTMLInputElement>(null);
  const parallelRef = useRef<HTMLDivElement>(null);
  const parallelMenuRef = useRef<HTMLDivElement>(null);
  const searchInputRef = useRef<HTMLInputElement>(null);
  const railRef = useRef<HTMLDivElement>(null);
  const requestId = useRef(0);
  const navigationInFlight = useRef(false);
  const dragDepth = useRef(0);
  const dragOverlayTimer = useRef<number | null>(null);
  const dropDelayTimer = useRef<number | null>(null);
  const completedUploads = useRef(new Set<string>());
  const pendingArrivalNames = useRef(new Set<string>());
  const autoRefreshTimer = useRef<number | null>(null);
  const arrivalTimer = useRef<number | null>(null);
  const currentPathRef = useRef(currentPath);
  currentPathRef.current = currentPath;
  const pendingFocus = useRef<PendingFocus | null>(null);
  const focusTargetRef = useRef<(target: PendingFocus) => boolean>(() => false);
  const isNavigatingRef = useRef(false);
  // Synced in a layout effect, not during render: a discarded concurrent
  // render must not poison the guard the focus serving below reads.
  useLayoutEffect(() => {
    isNavigatingRef.current = isNavigating;
  });
  const dialogNonce = useRef(0);
  const deleteFocusRef = useRef<string | null>(null);

  const upload = useUploadSnapshot();

  // The toolbar's parallel default comes from the server bootstrap.
  useEffect(() => {
    uploadManager.setParallel(initial.upload.parallelDefault);
  }, [initial.upload.parallelDefault]);

  // True while the user is mid-action; auto refresh must never fight that work.
  const paneBusy = dialog !== null
    || dragging
    || dropWaitState !== null
    || zipPending > 0
    || authOverlay !== null
    || upload.active > 0;
  const backgroundBusy = useRef(paneBusy);
  useEffect(() => {
    backgroundBusy.current = paneBusy;
  });

  const queryResult = useQuery({
    queryKey: ["directory", currentPath],
    queryFn: ({ signal }) => fetchDirectory(currentPath, signal),
    ...(currentPath === initial.path ? { initialData: initial } : {}),
    staleTime: 60_000,
    retry: false,
    refetchOnWindowFocus: false,
    refetchInterval: () => {
      if (backgroundBusy.current) return false;
      if (typeof document !== "undefined" && document.visibilityState !== "visible") return false;
      return AUTO_REFRESH_MS;
    },
  });
  const queryRef = useRef(queryResult);
  queryRef.current = queryResult;

  const directory = queryResult.data ?? initial;

  // Background-refresh health for the statusbar: any successful read clears
  // the counter, each failed one (success data still on screen) adds to it.
  const lastSuccessAt = useRef(0);
  const lastFailureAt = useRef(0);
  useEffect(() => {
    if (queryResult.dataUpdatedAt && queryResult.dataUpdatedAt !== lastSuccessAt.current) {
      lastSuccessAt.current = queryResult.dataUpdatedAt;
      setRefreshFailures(0);
    }
  }, [queryResult.dataUpdatedAt]);
  useEffect(() => {
    if (queryResult.errorUpdatedAt && queryResult.errorUpdatedAt !== lastFailureAt.current) {
      lastFailureAt.current = queryResult.errorUpdatedAt;
      setRefreshFailures((count) => count + 1);
    }
  }, [queryResult.errorUpdatedAt]);

  // The rail is an overlay, so how far a focused row must stay clear of the
  // bottom edge is its measured height, published as --xw-rail-clearance.
  useEffect(() => {
    // The rail is part of this tree, so the ref is set by the first commit.
    const rail = railRef.current!;
    const apply = (): void => {
      const rect = rail.getBoundingClientRect();
      const clearance = rect.height ? Math.ceil(window.innerHeight - rect.top + 8) : 0;
      document.documentElement.style.setProperty("--xw-rail-clearance", `${clearance}px`);
    };
    apply();
    const observer = typeof ResizeObserver !== "undefined" ? new ResizeObserver(apply) : undefined;
    observer?.observe(rail);
    window.addEventListener("resize", apply);
    return () => {
      observer?.disconnect();
      window.removeEventListener("resize", apply);
      document.documentElement.style.removeProperty("--xw-rail-clearance");
    };
  }, []);

  const closeParallel = useCallback((): void => {
    setParallelOpen(false);
    parallelRef.current?.querySelector<HTMLElement>(".parallel-trigger")?.focus();
  }, []);

  // Focus moves into the popover as it opens, so Escape is handled by the
  // popover's own key path instead of the file row that opened it.
  useEffect(() => {
    if (!parallelOpen) return;
    // Opening renders the dropdown in the same commit, so the ref is set.
    const menu = parallelMenuRef.current!;
    (menu.querySelector<HTMLInputElement>("input[type='radio']") ?? (menu as unknown as HTMLElement)).focus();
  }, [parallelOpen]);

  // A pointer-down outside the picker closes it (the popover's own outside
  // handling only listens for mousedown, which touch/pen transitions skip).
  useEffect(() => {
    if (!parallelOpen) return;
    const onPointerDown = (event: PointerEvent): void => {
      if (!parallelRef.current?.contains(event.target as Node)) setParallelOpen(false);
    };
    document.addEventListener("pointerdown", onPointerDown);
    return () => document.removeEventListener("pointerdown", onPointerDown);
  }, [parallelOpen]);

  const addToast = (
    message: string,
    kind: FileToast["kind"] = "success",
    action?: FileToast["action"],
    duration = 5200,
    technical?: FileToast["technical"],
  ): void => {
    const id = Date.now() + Math.random();
    const toast: FileToast = {
      id,
      message,
      kind,
      duration,
      ...(action ? { action } : {}),
      ...(technical ? { technical } : {}),
    };
    setToasts((current) => [...current.slice(-2), toast]);
  };

  const dismissToast = (id: number): void => setToasts((current) => current.filter((item) => item.id !== id));
  const addFailureToast = (failure: FailureNotice): void => {
    addToast(failure.message, "error", undefined, failure.technical ? 15000 : 5200, failure.technical);
  };

  /** SPA links keep real hrefs: a modifier-click or middle-click must reach
   *  the browser instead of the in-app fade, so a new tab still works. */
  const spaActivate = (event: React.MouseEvent, run: () => void): void => {
    if (event.metaKey || event.ctrlKey || event.shiftKey || event.altKey || event.button !== 0) return;
    event.preventDefault();
    run();
  };

  /** Leave for another document, marking app-panel handovers on the way. */
  const openDocument = (href: string, handoverTo = false): void => {
    if (pageLeaving) return;
    if (handoverTo) markHandover();
    setPageLeaving(true);
    window.setTimeout(() => location.assign(href), prefersReducedMotion() ? 0 : 170);
  };

  const navigate = useCallback(
    async (path: string, historyMode: "push" | "none" = "push", focus: PendingFocus | null = FIRST_ROW): Promise<void> => {
      const id = ++requestId.current;
      navigationInFlight.current = true;
      const animate = historyMode === "push" && !prefersReducedMotion();
      try {
        // Start the fetch immediately and run the leave animation
        // concurrently, so navigation never idles waiting out the delay
        // before the network request begins.
        const fetchStartedAt = Date.now();
        const fetchPromise = queryClient.fetchQuery({
          queryKey: ["directory", path],
          queryFn: ({ signal }) => fetchDirectory(path, signal),
          staleTime: 0,
          retry: false,
        });
        const leavePromise = animate
          ? new Promise((resolve) => window.setTimeout(resolve, LIST_LEAVE_MS))
          : Promise.resolve();
        if (animate) {
          setListLeaving(true);
        } else {
          setListLeaving(false);
        }
        setIsNavigating(true);
        try {
          const [, next] = await Promise.all([leavePromise, fetchPromise]);
          if (id !== requestId.current) return;
          setNavError(null);
          // The fetch cached under the requested path (trailing slash and
          // all); the view observes the canonical server path, so seed
          // that key before switching or it fetches the listing twice.
          // Unless the canonical key already received newer data while this
          // (slower, aliased) fetch was in flight; seeding then would roll
          // it back to this fetch's older snapshot.
          const canonicalUpdatedAt = queryClient.getQueryState(["directory", next.path])?.dataUpdatedAt;
          if (canonicalUpdatedAt === undefined || canonicalUpdatedAt <= fetchStartedAt) {
            queryClient.setQueryData(["directory", next.path], next);
          }
          setCurrentPath(next.path);
          setSelected(new Set());
          setLastSelected(null);
          setActionsPath(null);
          setRovingPath(null);
          document.title = `X-wing — ${next.path}`;
          const url = encodePath(next.path === "/" ? "/" : `${next.path}/`);
          if (historyMode === "push") history.pushState({ path: next.path }, "", url);
          // A folder URL carries no filter: the query belongs to the listing
          // the user was filtering, not to the folder they just opened.
          if (historyMode !== "none") setQueryText("");
          pendingFocus.current = focus;
        } catch (error) {
          if (id !== requestId.current) return;
          if (error instanceof Error && error.name === "AbortError") return;
          setNavError({ path, historyMode, failure: errorFailure(error) });
        }
      } finally {
        if (id === requestId.current) {
          navigationInFlight.current = false;
          setIsNavigating(false);
          setListLeaving(false);
        }
      }
    },
    [queryClient],
  );

  const refreshDirectory = useCallback(
    async (focus: PendingFocus | null = FIRST_ROW): Promise<void> => {
      const path = currentPathRef.current;
      const id = ++requestId.current;
      navigationInFlight.current = true;
      setIsNavigating(true);
      // A refresh supersedes any in-flight navigation, whose guarded cleanup
      // will no longer clear the leave state it set; take ownership of it
      // here so the list cannot stay faded at zero opacity.
      setListLeaving(false);
      try {
        // A same-key read already in flight may predate the mutation this
        // refresh serves (two creates back to back); joining it would focus
        // against a listing taken before the new folder existed. Cancel it
        // so the read below starts after that mutation completed.
        await queryClient.cancelQueries({ queryKey: ["directory", path], exact: true });
        const next = await queryClient.fetchQuery({
          queryKey: ["directory", path],
          queryFn: ({ signal }) => fetchDirectory(path, signal),
          staleTime: 0,
          retry: false,
        });
        if (id !== requestId.current) return;
        if (next.path !== path) setCurrentPath(next.path);
        setNavError(null);
        pendingFocus.current = focus;
      } catch (error) {
        if (id !== requestId.current) return;
        setNavError({ path, historyMode: "none", failure: errorFailure(error) });
      } finally {
        if (id === requestId.current) {
          navigationInFlight.current = false;
          setIsNavigating(false);
        }
      }
    },
    [queryClient],
  );

  /** Drop selection paths the latest listing no longer contains. Pruning
   *  only: paths that survive stay selected, anchor included. */
  const pruneSelection = useCallback((presentFiles: XwingFile[]): void => {
    const present = new Set(presentFiles.map((file) => file.path));
    setSelected((current) => {
      const kept = [...current].filter((selectedPath) => present.has(selectedPath));
      return kept.length === current.size ? current : new Set(kept);
    });
    setLastSelected((current) => (current && present.has(current) ? current : null));
  }, []);

  // Every accepted directory update reconciles the selection — the quiet
  // refetch, the interval refresh, and mutation refreshes alike. Folder
  // navigation still resets wholesale in `navigate` above.
  useEffect(() => {
    if (queryResult.data) pruneSelection(queryResult.data.files);
  }, [queryResult.data, pruneSelection]);

  /** Re-read the open folder quietly: no selection reset, no error surface. */
  const refreshListingQuiet = useCallback(async (): Promise<void> => {
    if (navigationInFlight.current) return;
    await queryRef.current.refetch({ throwOnError: false });
  }, []);

  useEffect(() => {
    history.replaceState({ path: initial.path }, "", location.href);
    const onPop = (): void => {
      setQueryText(new URLSearchParams(location.search).get("q") ?? "");
      void navigate(location.pathname, "none");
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
    // The bootstrap path is read once, on mount.
  }, [navigate]);

  useEffect(() => {
    dismissBootCard(document, window, handover);
  }, [handover]);

  useEffect(() => {
    const onAuthRedirect = (): void => setAuthOverlay("expired");
    window.addEventListener(AUTH_REDIRECT_EVENT, onAuthRedirect);
    return () => window.removeEventListener(AUTH_REDIRECT_EVENT, onAuthRedirect);
  }, []);

  useEffect(() => {
    const seconds = Number.parseInt(document.body.dataset.authIdleTimeout || "0", 10);
    return startAuthIdleTimer({ idleTimeoutSeconds: seconds, onExpire: beginAuthRedirect });
  }, []);

  // Background re-reads: on returning to the tab, quietly (the interval
  // itself is the query's refetchInterval, which pauses while busy/hidden).
  useEffect(() => {
    const tick = (): void => {
      if (document.visibilityState !== "visible" || backgroundBusy.current) return;
      void refreshListingQuiet();
    };
    const onVisibilityChange = (): void => tick();
    document.addEventListener("visibilitychange", onVisibilityChange);
    return () => document.removeEventListener("visibilitychange", onVisibilityChange);
  }, [refreshListingQuiet]);

  useEffect(() => {
    const newlyCompleted = upload.items.filter(
      (item) => item.status === "completed" && !completedUploads.current.has(item.id),
    );
    for (const item of newlyCompleted) completedUploads.current.add(item.id);

    const relevant = newlyCompleted.filter((item) => item.destination === directory.path);
    if (!relevant.length) return;

    for (const item of relevant) {
      const topLevelName = item.relativePath.split("/").find(Boolean);
      if (topLevelName) pendingArrivalNames.current.add(topLevelName);
    }
    window.clearTimeout(autoRefreshTimer.current!);
    const refreshPath = directory.path;
    autoRefreshTimer.current = window.setTimeout(() => {
      autoRefreshTimer.current = null;
      if (currentPathRef.current !== refreshPath) {
        pendingArrivalNames.current.clear();
        return;
      }
      const names = new Set(pendingArrivalNames.current);
      pendingArrivalNames.current.clear();
      setArrivingNames(names);
      void refreshListingQuiet().finally(() => {
        window.clearTimeout(arrivalTimer.current!);
        arrivalTimer.current = window.setTimeout(() => setArrivingNames(new Set()), 700);
      });
    }, prefersReducedMotion() ? 0 : 140);
  }, [directory.path, upload.items, refreshListingQuiet]);

  useEffect(() => () => {
    window.clearTimeout(autoRefreshTimer.current!);
    window.clearTimeout(arrivalTimer.current!);
  }, []);

  // Filtering runs over the already-sorted list, so a filter never changes
  // the order the user chose.
  const files = useMemo(() => {
    const sorted = sortFiles(directory.files, sort);
    const needle = query.trim().toLowerCase();
    return needle ? sorted.filter((file) => file.name.toLowerCase().includes(needle)) : sorted;
  }, [directory.files, query, sort]);

  /** The filter is mirrored into `?q=` so the state is shareable and restorable. */
  const updateQuery = (value: string): void => {
    setQueryText(value);
    const url = new URL(location.href);
    if (value) url.searchParams.set("q", value);
    else url.searchParams.delete("q");
    history.replaceState(history.state, "", url);
  };

  const updateSort = (key: SortKey): void => {
    setSort((current) => {
      const next = nextSort(current, key);
      try {
        localStorage.setItem(sortStorageKey(directory.user.name), JSON.stringify(next));
      } catch {
        /* Storage can be unavailable (private mode); the sort still applies now. */
      }
      return next;
    });
  };

  const toggleAll = (): void => {
    setSelected(selected.size === files.length ? new Set() : new Set(files.map((file) => file.path)));
    setLastSelected(null);
  };

  const toggleSelection = (file: XwingFile, index: number, gesture: { range: boolean; additive: boolean }): void => {
    setSelected((current) => {
      if (!gesture.range && !gesture.additive) {
        return current.size === 1 && current.has(file.path) ? new Set() : new Set([file.path]);
      }
      const next = new Set(current);
      const shouldSelect = !current.has(file.path);
      if (gesture.range) {
        for (const path of selectionRange(files, lastSelected, index)) {
          if (shouldSelect) next.add(path);
          else next.delete(path);
        }
      } else if (shouldSelect) {
        next.add(file.path);
      } else {
        next.delete(file.path);
      }
      return next;
    });
    setLastSelected(file.path);
  };

  const clearSelection = (): void => {
    setSelected(new Set());
    setLastSelected(null);
  };

  const clearSelectionAndRefocus = (): void => {
    // The Clear button only renders with a selection, so a path exists.
    const focusPath = (lastSelected ?? selected.values().next().value)!;
    clearSelection();
    focusFileRow(focusPath);
  };

  // ── Mutations ──────────────────────────────────────────────────────────
  const restoreMutation = useMutation({
    mutationFn: (transaction: string) => restoreRequest(transaction),
    onSuccess: async (data) => {
      const count = data.restored ?? 0;
      addToast(count ? `${count} item${count === 1 ? "" : "s"} restored` : "Deleted items restored", "restored", undefined, 15000);
      await refreshDirectory(FIRST_ROW);
    },
    onError: (error) => {
      addFailureToast(errorFailure(error));
    },
  });

  const mkdirMutation = useMutation({
    mutationFn: async (name: string): Promise<string> => {
      const base = currentPathRef.current;
      const target = `${base === "/" ? "" : base}/${encodeURIComponent(name)}/`;
      await mkdirRequest(target);
      return name;
    },
    onSuccess: async (name) => {
      addToast(`Created ${name}`);
      pendingFocus.current = { kind: "name", name };
      setDialog(null);
      await refreshDirectory({ kind: "name", name });
    },
  });

  const renameMutation = useMutation({
    mutationFn: async ({ path, newName }: { path: string; newName: string }): Promise<string> => {
      await renameRequest(path, renameDestination(path, newName));
      return newName;
    },
    onSuccess: async (newName) => {
      addToast(`Renamed to ${newName}`, "success");
      pendingFocus.current = { kind: "name", name: newName };
      setDialog(null);
      await refreshDirectory({ kind: "name", name: newName });
    },
  });

  const deleteMutation = useMutation({
    mutationFn: (paths: string[]) => deleteRequest(paths),
    onSuccess: async (data, paths) => {
      const focusAfterDelete = deleteFocusRef.current;
      setDialog(null);
      setSelected(new Set());
      setLastSelected(null);
      addToast(
        `${paths.length} item${paths.length === 1 ? "" : "s"} deleted`,
        "deleted",
        data.transaction_id
          ? {
              label: "Undo",
              run: () => restoreMutation.mutate(data.transaction_id!),
            }
          : undefined,
        15000,
      );
      const focus: PendingFocus = { kind: "path", path: focusAfterDelete, fallbackToFirst: false };
      pendingFocus.current = focus;
      await refreshDirectory(focus);
    },
  });

  const downloadZipMutation = useMutation({
    mutationFn: ({ paths, base }: { paths: string[]; base: string }) => downloadZipRequest(paths, base),
  });

  // The dialogs own the pending guard (their submit ref blocks re-entry),
  // so these wrappers only translate a failed mutation into dialog copy.
  const submitMkdir = async (name: string): Promise<FailureNotice | null> => {
    try {
      await mkdirMutation.mutateAsync(name);
      return null;
    } catch (error) {
      return errorFailure(error);
    }
  };

  const submitRename = async (path: string, _name: string, newName: string): Promise<FailureNotice | null> => {
    try {
      await renameMutation.mutateAsync({ path, newName });
      return null;
    } catch (error) {
      return errorFailure(error);
    }
  };

  const submitDelete = async (paths: string[]): Promise<FailureNotice | null> => {
    // A background refresh can prune the listing while this confirmation is
    // open; submitting paths that vanished fails the whole batch server-side.
    // Close instead and let the user confirm the remaining selection.
    const present = new Set(directory.files.map((file) => file.path));
    if (paths.some((path) => !present.has(path))) {
      addFailureToast({
        message:
          "Nothing was deleted. The listing changed while the confirmation was open, so confirm the remaining selection again.",
        technical: undefined,
      });
      setDialog(null);
      return null;
    }
    deleteFocusRef.current = nearestSurvivor(files, paths);
    try {
      await deleteMutation.mutateAsync(paths);
      return null;
    } catch (error) {
      return errorFailure(error);
    }
  };

  // The Download button disables while zipPending > 0 (and Mantine blocks
  // activation of a disabled button), so no second request can start here.
  const downloadSelected = async (): Promise<void> => {
    const paths = [...selected];
    setZipPending(paths.length);
    try {
      await downloadZipMutation.mutateAsync({ paths, base: directory.path });
    } catch (error) {
      if (!(error instanceof Error && error.message === "authentication required")) {
        addFailureToast(errorFailure(error));
      }
    } finally {
      setZipPending(0);
    }
  };

  // ── Dialog openers ─────────────────────────────────────────────────────
  const openMkdir = (): void => {
    dialogNonce.current += 1;
    setDialog({ kind: "mkdir", nonce: dialogNonce.current });
  };

  const openRename = (file: XwingFile): void => {
    if (!(directory.permissions.write && directory.permissions.delete)) return;
    dialogNonce.current += 1;
    setDialog({ kind: "rename", path: file.path, name: file.name, nonce: dialogNonce.current });
  };

  const openDelete = (paths: string[]): void => {
    dialogNonce.current += 1;
    setDialog({ kind: "delete", paths: [...paths], nonce: dialogNonce.current });
  };

  const openDeleteKey = (file: XwingFile): void => {
    if (!directory.permissions.delete) return;
    openDelete(selected.size ? [...selected] : [file.path]);
  };

  const openFile = (file: XwingFile): void => {
    if (file.kind === "directory") {
      void navigate(file.path);
    } else {
      openDocument(`${file.path}${file.editable ? "?edit" : ""}`, file.editable);
    }
  };

  // Global keys: `/` focuses the filter, Escape clears the selection and
  // Delete/Backspace deletes it — none of them while typing or in a modal.
  // Escape is the one exception checked first: it closes an open dialog
  // (unless a submit is pending) and nothing else, so the keypress that
  // dismisses a dialog can never also clear the selection behind it. The
  // dialogs' Mantine Modal has closeOnEscape={false} for the same reason.
  useEffect(() => {
    const handleGlobalKey = (event: KeyboardEvent): void => {
      if (event.key === "Escape" && dialog) {
        if (!dialogPending) {
          event.preventDefault();
          setDialog(null);
        }
        return;
      }
      // The parallel picker owns Escape next, ahead of the aria-modal guard
      // below: a just-closed dialog keeps aria-modal in the DOM through its
      // exit transition, and that must not swallow the picker's Escape.
      // (A dialog in state already returned above, and opening one closes
      // the picker first, so the two never genuinely stack.)
      // The DOM check covers a press that lands after the popover commits
      // but before this effect re-registers with parallelOpen=true.
      if (
        event.key === "Escape" &&
        !event.defaultPrevented &&
        (parallelOpen || document.querySelector("#parallel-menu") !== null)
      ) {
        event.preventDefault();
        closeParallel();
        return;
      }
      if (event.defaultPrevented || document.querySelector("[aria-modal='true']")) return;
      const target = event.target instanceof HTMLElement ? event.target : null;
      const typing = Boolean(target?.matches("input, textarea, select")) || Boolean(target?.isContentEditable);
      if (event.key === "/" && !typing) {
        event.preventDefault();
        searchInputRef.current?.focus();
      } else if (event.key === "Escape" && selected.size && !typing) {
        event.preventDefault();
        clearSelection();
      } else if (DELETE_KEYS[event.key] && selected.size && directory.permissions.delete && !parallelOpen && !typing) {
        event.preventDefault();
        openDelete([...selected]);
      }
    };
    document.addEventListener("keydown", handleGlobalKey);
    return () => document.removeEventListener("keydown", handleGlobalKey);
  }, [closeParallel, dialog, dialogPending, directory.permissions.delete, parallelOpen, selected]);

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
      addToast("That selection contained no files. Try again, or drag the file into the page.", "error");
      return;
    }
    uploadManager.add(Array.from(list), directory.path, directory.upload.chunkSize);
  };

  /**
   * Dropping a folder hands us the folder itself, not its contents, so the
   * drop is walked before anything is queued. `collectDroppedEntries` reads
   * `dataTransfer.items` synchronously for that reason.
   */
  const queueDrop = async (dataTransfer: DataTransfer | null): Promise<void> => {
    if (!directory.permissions.write) return;
    const { entries, skipped } = await collectDroppedEntries(dataTransfer);
    if (entries.length === 0) {
      addToast(
        skipped > 0
          ? "Nothing could be read from that drop. Use the upload button instead."
          : "That drop contained no files. Drag files or a folder, or use the upload button.",
        "error",
      );
      return;
    }
    uploadManager.add(entries, directory.path, directory.upload.chunkSize);
  };

  // The veil is for a load that is actually slow; anything quicker would
  // only flicker one.
  useEffect(() => {
    if (!isNavigating) {
      setSlowLoad(false);
      return;
    }
    const timer = window.setTimeout(() => setSlowLoad(true), SLOW_LOAD_MS);
    return () => window.clearTimeout(timer);
  }, [isNavigating]);
  const transitioning = slowLoad && isNavigating;

  // One notice names every capability this account is missing, and every
  // control policy disables points at it with aria-describedby.
  const notice = permissionNotice(directory.permissions);
  const policyHint = notice ? "permission-notice" : undefined;

  /**
   * Serve the focus an action queued, once the listing it targets has
   * committed and no dialog is open. Served from a layout effect below, so
   * the focus lands in the same commit as the listing, before paint and
   * before any passive effect can move it. The dialog gate is the dialog
   * state, not the modal's DOM node: an exiting modal lingers in the DOM
   * behind a frame-driven transition, and waiting for that node to vanish
   * strands the queue on engines where frames stall. A row the virtual
   * window has not mounted is scrolled in by the table instead. An
   * auto-refresh queues nothing and leaves focus alone.
   */
  const servePendingFocus = useCallback((): void => {
    const pending = pendingFocus.current;
    if (!pending || isNavigatingRef.current) return;
    pendingFocus.current = null;
    const rows = Array.from(document.querySelectorAll<HTMLElement>(".file-row"));
    const named = pending.kind === "name"
      ? rows.find((row) => row.querySelector(".filename")?.getAttribute("title") === pending.name)
      : undefined;
    const byPath = pending.kind === "name" ? undefined : rows.find((row) => row.dataset.path === pending.path);
    const fallback = pending.kind === "name" ? undefined : pending.fallbackToFirst ? rows[0] : undefined;
    const target = named ?? byPath ?? fallback;
    if (target) {
      target.focus();
      return;
    }
    if (focusTargetRef.current(pending)) return;
    document.getElementById("file-list")?.focus();
  }, []);

  useLayoutEffect(() => {
    if (dialog !== null) return;
    servePendingFocus();
  }, [directory, queryResult.dataUpdatedAt, dialog, isNavigating, servePendingFocus]);

  const totalSize = directory.files.reduce((sum, file) => sum + (file.size ?? 0), 0);
  const countLabel = query.trim()
    ? `${files.length} of ${directory.files.length} items`
    : `${directory.files.length} items`;

  return (
    <m.div
      className="xw-app"
      initial={reduced ? false : { opacity: 0, y: 6 }}
      animate={pageLeaving ? { opacity: 0, y: -5 } : { opacity: 1, y: 0 }}
      transition={pageLeaving
        ? { duration: presenceDuration(reduced, 0.17), ease: "easeIn" }
        : { duration: presenceDuration(reduced, handover ? 0.17 : 0.34), ease: EASE_OUT }}
      onDragEnter={(event) => {
        event.preventDefault();
        if (!directory.permissions.write) return;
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
      onDrop={(event) => {
        event.preventDefault();
        clearDropFeedback();
        void queueDrop(event.dataTransfer);
      }}
    >
      <TransitionVeil active={transitioning} label="Switching…" />
      <a className="skip-link" href="#file-list">
        Skip to files
      </a>
      <h1 className="sr-only">{crumbLabel(directory.breadcrumbs[directory.breadcrumbs.length - 1]?.name ?? "")}</h1>
      <AppHeader
        context="FILES"
        user={directory.user}
        isAdmin={Boolean(directory.admin)}
        currentPage="files"
        onBrandClick={(event) => spaActivate(event, () => openDocument("/", true))}
        onAccountLinkClick={(event) => {
          const anchor = event.currentTarget as HTMLAnchorElement;
          if (anchor.getAttribute("href") === "/admin") {
            spaActivate(event, () => openDocument("/admin", true));
          }
        }}
        onSignOut={(event) => {
          event.preventDefault();
          setAuthOverlay("logout");
          const form = event.currentTarget;
          window.setTimeout(() => form.submit(), AUTH_REDIRECT_DELAY_MS);
        }}
      />

      <main className="workspace">
        <section className="location" aria-label="Current location">
          <Breadcrumbs
            aria-label="Breadcrumb"
            className="crumbs"
            separator={<span className="slash" aria-hidden="true">/</span>}
          >
            {directory.breadcrumbs.map((crumb, index) => {
              const label = crumbLabel(crumb.name);
              return index === directory.breadcrumbs.length - 1 ? (
                <span key={crumb.path} className="crumb current" aria-current="page">
                  {label}
                </span>
              ) : (
                <Anchor
                  key={crumb.path}
                  component="a"
                  href={crumb.path}
                  className="crumb"
                  onClick={(event) => spaActivate(event, () => void navigate(crumb.path))}
                >
                  {label}
                </Anchor>
              );
            })}
          </Breadcrumbs>
          <Text className="location-meta" size="xs" c="dimmed">
            <span>{countLabel}</span>
            <span>·</span>
            <span>{formatBytes(totalSize)}</span>
          </Text>
        </section>

        {notice ? (
          <Alert id="permission-notice" color="yellow" variant="light" role="status">
            {notice}
          </Alert>
        ) : null}

        <section className="actionbar" aria-label="File actions" aria-describedby={policyHint}>
          <Group gap="sm">
            <Button
              color="xwing"
              leftSection={<IconUpload size={16} stroke={1.8} aria-hidden />}
              disabled={!directory.permissions.write}
              aria-describedby={policyHint}
              onClick={() => fileInput.current?.click()}
            >
              Upload files
            </Button>
            <Tooltip label="Upload folder" events={{ hover: true, focus: true, touch: true }}>
              <Button
                className="btn-secondary"
                variant="default"
                leftSection={<IconFolderUp size={16} stroke={1.8} aria-hidden />}
                aria-label="Upload folder"
                disabled={!directory.permissions.write}
                aria-describedby={policyHint}
                onClick={() => folderInput.current?.click()}
              >
                Upload folder
              </Button>
            </Tooltip>
            <Button
              className="btn-secondary"
              variant="default"
              leftSection={<IconFolderPlus size={16} stroke={1.8} aria-hidden />}
              aria-label="New folder"
              disabled={!directory.permissions.write}
              aria-describedby={policyHint}
              onClick={openMkdir}
            >
              New folder
            </Button>
            <input
              ref={fileInput}
              type="file"
              multiple
              hidden
              aria-hidden="true"
              tabIndex={-1}
              onChange={(event) => {
                if (event.target.files) {
                  clearDropFeedback();
                  queueFiles(event.target.files);
                }
                event.currentTarget.value = "";
              }}
            />
            <input
              ref={folderInput}
              type="file"
              multiple
              hidden
              aria-hidden="true"
              tabIndex={-1}
              {...({ webkitdirectory: "" } as React.InputHTMLAttributes<HTMLInputElement>)}
              onChange={(event) => {
                if (event.target.files) {
                  clearDropFeedback();
                  queueFiles(event.target.files);
                }
                event.currentTarget.value = "";
              }}
            />
          </Group>

          <Group gap="sm">
            <TextInput
              ref={searchInputRef}
              className="filter-input"
              type="search"
              enterKeyHint="search"
              autoComplete="off"
              aria-label="Filter files by name"
              placeholder="Filter files…"
              value={query}
              leftSection={<IconSearch size={16} stroke={1.8} aria-hidden />}
              rightSection={query ? (
                <Tooltip label="Clear filter" events={{ hover: true, focus: true, touch: true }}>
                  <ActionIcon
                    variant="subtle"
                    color="gray"
                    size="sm"
                    aria-label="Clear filter"
                    onClick={() => {
                      updateQuery("");
                      searchInputRef.current?.focus();
                    }}
                  >
                    <IconX size={14} stroke={1.8} aria-hidden />
                  </ActionIcon>
                </Tooltip>
              ) : undefined}
              onChange={(event) => updateQuery(event.target.value)}
            />
            <div
              className="parallel-wrap"
              ref={parallelRef}
              onBlur={(event) => {
                if (parallelOpen && !event.currentTarget.contains(event.relatedTarget as Node | null)) {
                  setParallelOpen(false);
                }
              }}
            >
              <Popover
                opened={parallelOpen}
                onChange={(open) => setParallelOpen(open)}
                position="bottom-end"
                withinPortal={false}
                trapFocus={false}
                // The global Escape handler owns closing (it also returns
                // focus to the trigger); a second Escape owner here races
                // it and drops focus to <body> instead.
                closeOnEscape={false}
              >
                <Popover.Target>
                  <Button
                    className="parallel-trigger"
                    variant="default"
                    aria-label={`Parallel uploads: ${upload.parallel}`}
                    aria-expanded={parallelOpen}
                    aria-controls={parallelOpen ? "parallel-menu" : undefined}
                    rightSection={<IconChevronDown size={16} stroke={1.8} aria-hidden />}
                    onClick={() => {
                      if (parallelOpen) closeParallel();
                      else setParallelOpen(true);
                    }}
                  >
                    <span className="parallel-copy">
                      <span>Parallel</span>
                      <strong>{upload.parallel}</strong>
                    </span>
                  </Button>
                </Popover.Target>
                {parallelOpen ? (
                <Popover.Dropdown
                  ref={parallelMenuRef}
                  id="parallel-menu"
                  className="parallel-menu"
                  role="group"
                  aria-label="Parallel uploads"
                  tabIndex={-1}
                >
                  <Text id="parallel-menu-title" size="xs" c="dimmed" tt="uppercase" fw={500} px="xs" pt={4} pb="xs">
                    Parallel uploads
                  </Text>
                  <div role="radiogroup" aria-labelledby="parallel-menu-title">
                    {PARALLEL_VALUES.map((value) => {
                      const isCurrent = upload.parallel === value;
                      return (
                        <label
                          key={value}
                          className={`parallel-option${isCurrent ? " selected" : ""}`}
                          onClick={() => {
                            uploadManager.setParallel(value);
                            closeParallel();
                          }}
                        >
                          <input
                            type="radio"
                            name="parallel"
                            value={value}
                            checked={isCurrent}
                            onChange={() => {
                              uploadManager.setParallel(value);
                              closeParallel();
                            }}
                          />
                          <span>
                            <strong>{value}</strong>
                            <small>{value === 1 ? "upload at a time" : "uploads at a time"}</small>
                          </span>
                          {isCurrent ? <IconCheck size={16} stroke={1.8} aria-hidden /> : null}
                        </label>
                      );
                    })}
                  </div>
                </Popover.Dropdown>
                ) : null}
              </Popover>
            </div>
          </Group>
        </section>

        {selected.size > 0 ? (
          <section className="selection-bar selection-actions" aria-label="Selection actions">
            <Group gap="sm">
              <Badge className="selection-pill" color="xwing" variant="light">
                {selected.size} selected
              </Badge>
              <Button
                variant="default"
                leftSection={<IconDownload size={16} stroke={1.8} aria-hidden />}
                aria-label="Download selected as zip"
                disabled={zipPending > 0}
                aria-busy={zipPending > 0}
                onClick={() => void downloadSelected()}
              >
                Download zip
              </Button>
              <Button
                color="red"
                variant="light"
                leftSection={<IconTrash size={16} stroke={1.8} aria-hidden />}
                aria-label="Delete selected"
                disabled={!directory.permissions.delete}
                aria-describedby={!directory.permissions.delete ? policyHint : undefined}
                onClick={() => openDelete([...selected])}
              >
                Delete
              </Button>
              <Button className="button ghost" variant="subtle" onClick={clearSelectionAndRefocus}>
                Clear
              </Button>
            </Group>
          </section>
        ) : (
          // Reserve the bar's height while nothing is selected. Mounting the
          // bar on first selection would otherwise shove the listing down
          // between a double-click's two presses, and the second press would
          // land on whatever slid under the pointer instead of opening the row.
          <div className="selection-bar-space" aria-hidden="true" />
        )}

        <section
          className="file-surface"
          aria-label="Files and folders"
          aria-busy={isNavigating}
          onKeyDown={(event) => {
            if ((event.target as Element).closest(".file-row")) return;
            if (DELETE_KEYS[event.key] && directory.permissions.delete && selected.size) {
              event.preventDefault();
              openDelete([...selected]);
            } else if (event.key === "Escape" && selected.size) {
              event.preventDefault();
              clearSelection();
            }
          }}
        >
          <FileTable
            files={files}
            directoryPath={directory.path}
            selected={selected}
            sort={sort}
            onSort={updateSort}
            onToggleAll={toggleAll}
            onToggleFile={toggleSelection}
            onOpenFile={openFile}
            onRenameFile={openRename}
            onDeleteFile={(file) => openDelete([file.path])}
            onDeleteKeyFile={openDeleteKey}
            onClearSelection={clearSelection}
            permissions={directory.permissions}
            policyHint={policyHint}
            loading={isNavigating}
            error={navError?.failure ?? null}
            // The retry button only renders inside the error panel, which
            // only shows when a navigation error is on screen. Retrying
            // keeps the failed load's history mode, so a push navigation
            // still drops the current folder's filter on success.
            onRetry={() => void navigate(navError!.path, navError!.historyMode, FIRST_ROW)}
            query={query}
            onClearQuery={() => updateQuery("")}
            onUploadFiles={() => fileInput.current?.click()}
            arrivingNames={arrivingNames}
            rovingPath={rovingPath}
            onFocusRow={setRovingPath}
            actionsPath={actionsPath}
            actionsAnchor={actionsAnchor}
            onToggleActions={(file) => {
              const next = actionsPath === file.path ? null : file.path;
              setActionsPath(next);
              if (next) setActionsAnchor(null);
            }}
            onOpenActions={(file) => {
              setActionsPath(file.path);
              setActionsAnchor(null);
            }}
            onOpenActionsAt={(file, point) => {
              setActionsPath(file.path);
              setActionsAnchor(point);
            }}
            onCloseActions={(file) => setActionsPath((current) => (current === file.path ? null : current))}
            dialogOpen={dialog !== null}
            listLeaving={listLeaving}
            registerFocusTarget={(handler) => {
              focusTargetRef.current = handler;
            }}
          />
          <div className="statusbar">
            <span className="statusbar-count">{countLabel}</span>
            <span className="drop-hint">
              {directory.permissions.write ? "Drop files anywhere to upload" : "Browsing — uploads are disabled"}
            </span>
            {refreshFailures >= REFRESH_FAILURE_NOTICE ? (
              <span role="status">Couldn’t refresh — retrying</span>
            ) : null}
          </div>
        </section>

        <AnimatePresence initial={false}>
          {dragging ? (
            <m.div
              key="drop-target"
              className="drop-target"
              role="status"
              aria-live="polite"
              initial={reduced ? false : { opacity: 0, scale: 0.985 }}
              animate={{ opacity: 1, scale: 1 }}
              exit={reduced ? { opacity: 1 } : { opacity: 0, scale: 0.985 }}
              transition={{ duration: presenceDuration(reduced), ease: EASE_OUT }}
            >
              <span className="drop-target-icon" aria-hidden="true">
                <IconUpload size={22} stroke={1.8} />
              </span>
              <strong>Drop files here</strong>
              <span>Upload to {directory.path}</span>
            </m.div>
          ) : null}
        </AnimatePresence>

        <div className="notify-rail" ref={railRef}>
          <ToastRail
            toasts={toasts}
            onDismissToast={dismissToast}
            dropWaitState={dropWaitState}
            onChooseFiles={() => fileInput.current?.click()}
            onDismissDropWait={clearDropFeedback}
          />
          <AnimatePresence initial={false}>
            {upload.items.length > 0 ? <UploadDock key="dock" snapshot={upload} /> : null}
          </AnimatePresence>
        </div>

        {zipPending > 0 ? (
          <div className="zip-overlay" role="status" aria-live="polite">
            <Paper className="zip-overlay-card" shadow="lg" withBorder>
              <Loader color="xwing" aria-hidden />
              <span className="zip-overlay-text">
                Zipping {zipPending} file{zipPending === 1 ? "" : "s"}…
              </span>
            </Paper>
          </div>
        ) : null}
      </main>

      <FileDialogs
        dialog={dialog}
        onClose={() => setDialog(null)}
        onPendingChange={setDialogPending}
        onMkdir={submitMkdir}
        onRename={submitRename}
        onDelete={submitDelete}
        focusHandedOff={() => pendingFocus.current !== null || navigationInFlight.current}
        // Deferred one macrotask: the closing modal's focus trap returns
        // focus to the pre-dialog element as it deactivates during unmount,
        // and that passive-effect flush must not win over the row handoff.
        onExit={() => window.setTimeout(() => servePendingFocus(), 0)}
      />
      {authOverlay ? <AuthOverlay kind={authOverlay} /> : null}
    </m.div>
  );
}

export default FileBrowser;
