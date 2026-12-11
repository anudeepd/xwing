import React, { useCallback, useEffect, useRef, useState } from "react";
import {
  keepPreviousData,
  useMutation,
  useQuery,
  useQueryClient,
} from "@tanstack/react-query";
import { AnimatePresence } from "motion/react";
import * as m from "motion/react-m";
import type { Transition } from "motion/react";
import { ActionIcon, Button, Group, Modal, Text, Title } from "@mantine/core";
import { IconAlertCircle, IconCheck, IconX } from "@tabler/icons-react";
import { AppHeader } from "../../components/AppHeader";
import { prefersReducedMotion } from "../../format";
import { useScrollLock } from "../../use-scroll-lock";
import { consumeHandover, createAuthSession, dismissBootCard, markHandover } from "../../shared.js";
import {
  activityAnnouncement,
  createAdminApi,
  DEFAULT_ACTIVITY_FILTERS,
  overviewAnnouncement,
  trashAnnouncement,
  usersAnnouncement,
} from "./api";
import type {
  ActivityFilters,
  ActivityResponse,
  AdminBootstrap,
  CountResult,
  RestartResult,
  SaveUserPayload,
} from "./api";
import { ActivityView } from "./ActivityView";
import { LoadingCard, OverviewView } from "./OverviewView";
import { TrashView, trashPathsPreview } from "./TrashView";
import { UsersView } from "./UsersView";

type ToastKind = "success" | "error";
type Toast = { id: number; kind: ToastKind; message: string };
type ConfirmRequest = {
  title: string;
  message: string;
  confirmText: string;
  resolve: (confirmed: boolean) => void;
};

const EASE: [number, number, number, number] = [0.16, 1, 0.3, 1];
const EXIT_EASE: [number, number, number, number] = [0.4, 0, 1, 1];
const SHELL_ENTER: Transition = { duration: 0.34, ease: EASE };
const SHELL_LEAVE: Transition = { duration: 0.17, ease: EXIT_EASE };
const VIEW_ENTER: Transition = {
  opacity: { duration: 0.34, ease: EASE },
  y: { type: "spring", stiffness: 150, damping: 20, mass: 1 },
};
const VIEW_FROM = { opacity: 0.35, y: 14 };
const TOAST_ENTER: Transition = { duration: 0.2, ease: EASE };
const TOAST_EXIT: Transition = { duration: 0.18, ease: EXIT_EASE };

/** Matches the app's default toast duration, so admin feedback clears like a toast. */
const FEEDBACK_DURATION_MS = 5200;
const TAB_NAMES = ["overview", "users", "activity", "trash"];
const TABS = [
  { id: "overview", label: "Overview" },
  { id: "users", label: "Users" },
  { id: "activity", label: "Activity" },
  { id: "trash", label: "Trash" },
];

const METRICS_KEY = ["admin", "metrics"] as const;
const USERS_KEY = ["admin", "users"] as const;
const ACTIVITY_KEY = ["admin", "activity"] as const;
const TRASH_KEY = ["admin", "trash"] as const;

/** The open tab lives in the query string, so a console link is shareable and
 *  the back button walks the tabs. */
function tabFromLocation(): string {
  const requested = new URLSearchParams(location.search).get("tab") ?? "overview";
  return TAB_NAMES.includes(requested) ? requested : "overview";
}

function count(value: number, noun: string): string {
  return `${value} ${noun}${value === 1 ? "" : "s"}`;
}

function errorMessage(error: unknown, fallback: string): string {
  return error instanceof Error ? error.message : fallback;
}

export function AdminConsole({ bootstrap }: { bootstrap: AdminBootstrap }): React.JSX.Element {
  const reduced = prefersReducedMotion();
  const queryClient = useQueryClient();
  const [authSession] = useState(() =>
    createAuthSession({
      idleTimeoutSeconds: Number(document.body.dataset.authIdleTimeout ?? "0") || 0,
    }),
  );
  const [api] = useState(() => createAdminApi(authSession.authFetch));

  const [tab, setTab] = useState(tabFromLocation);
  const [appliedFilters, setAppliedFilters] = useState<ActivityFilters>({ ...DEFAULT_ACTIVITY_FILTERS });
  const [status, setStatus] = useState("");
  const [toast, setToast] = useState<Toast | null>(null);
  const [dialog, setDialog] = useState<ConfirmRequest | null>(null);
  // Mantine's lockScroll injects a nonce-less <style> that the CSP refuses;
  // useScrollLock locks via CSSOM instead (see use-scroll-lock.ts).
  useScrollLock(dialog !== null);
  const [leaving, setLeaving] = useState(false);
  // Arriving from the file browser or the editor: no cold-load card, and the
  // entrance matches the 170ms the other side spent leaving.
  const [handover] = useState(() => consumeHandover());

  const tabRef = useRef(tab);
  const viewEntered = useRef(false);
  const toastTimer = useRef<number | null>(null);
  const toastId = useRef(0);
  const lastDialog = useRef<ConfirmRequest | null>(null);
  if (dialog) lastDialog.current = dialog;

  useEffect(() => {
    tabRef.current = tab;
  }, [tab]);

  // ── Feedback ───────────────────────────────────────────────────────────────
  const showToast = useCallback((kind: ToastKind, message: string) => {
    if (toastTimer.current !== null) window.clearTimeout(toastTimer.current);
    toastTimer.current = null;
    toastId.current += 1;
    setToast({ id: toastId.current, kind, message });
    // Errors stay until dismissed or replaced; a success clears itself after
    // the same 5200ms the app uses.
    if (kind === "success") {
      toastTimer.current = window.setTimeout(() => {
        toastTimer.current = null;
        setToast(null);
      }, FEEDBACK_DURATION_MS);
    }
  }, []);

  const showError = useCallback(
    (error: unknown) => {
      showToast("error", errorMessage(error, "Something went wrong"));
    },
    [showToast],
  );

  useEffect(
    () => () => {
      if (toastTimer.current !== null) window.clearTimeout(toastTimer.current);
    },
    [],
  );

  const confirmAction = useCallback(
    (title: string, message: string, confirmText = "Confirm"): Promise<boolean> =>
      new Promise<boolean>((resolve) => setDialog({ title, message, confirmText, resolve })),
    [],
  );

  const closeDialog = useCallback((request: ConfirmRequest, confirmed: boolean) => {
    request.resolve(confirmed);
    setDialog(null);
  }, []);

  // ── Data (TanStack Query) ──────────────────────────────────────────────────
  // No retries: the console's first-load failure is the fatal screen and a
  // failed refresh is a toast, so exactly one attempt decides each outcome.
  const metricsQuery = useQuery({
    queryKey: METRICS_KEY,
    queryFn: ({ signal }) => api.getMetrics(signal),
    retry: false,
  });
  const usersQuery = useQuery({
    queryKey: USERS_KEY,
    queryFn: ({ signal }) => api.getUsers(signal),
    retry: false,
  });
  const activityQuery = useQuery({
    queryKey: [...ACTIVITY_KEY, appliedFilters],
    queryFn: ({ signal }) => api.getActivity(appliedFilters, signal),
    placeholderData: keepPreviousData,
    retry: false,
  });
  const trashQuery = useQuery({
    queryKey: TRASH_KEY,
    queryFn: ({ signal }) => api.getTrash(signal),
    retry: false,
  });

  const invalidate = useCallback(
    (queryKey: readonly unknown[]) => {
      void queryClient.invalidateQueries({ queryKey: [...queryKey] });
    },
    [queryClient],
  );

  // The shell paints straight away and each payload fills its view; a first
  // load that fails leaves a query with an error and no data, which is the
  // fatal screen. A failed refresh keeps its data and announces instead.
  // "First" means never succeeded: a new activity filter starts a fresh
  // query (placeholder data aside), so its failure must not be fatal either.
  const everSucceededRef = useRef({ metrics: false, users: false, activity: false, trash: false });
  if (metricsQuery.dataUpdatedAt) everSucceededRef.current.metrics = true;
  if (usersQuery.dataUpdatedAt) everSucceededRef.current.users = true;
  if (trashQuery.dataUpdatedAt) everSucceededRef.current.trash = true;
  if (activityQuery.dataUpdatedAt || activityQuery.isPlaceholderData) everSucceededRef.current.activity = true;
  const lastActivityRef = useRef<ActivityResponse | undefined>(undefined);
  if (activityQuery.data && !activityQuery.isPlaceholderData) {
    lastActivityRef.current = activityQuery.data;
  }
  const fatalQuery =
    ([
      ["users", usersQuery],
      ["metrics", metricsQuery],
      ["activity", activityQuery],
      ["trash", trashQuery],
    ] as const).find(
      ([name, query]) => query.isError && query.data === undefined && !everSucceededRef.current[name],
    )?.[1] ?? null;
  const fatal = fatalQuery ? errorMessage(fatalQuery.error, "Request failed") : null;

  const activeQuery =
    tab === "users" ? usersQuery : tab === "activity" ? activityQuery : tab === "trash" ? trashQuery : metricsQuery;

  // Announce the loaded view for the tab on screen, derived from query data
  // so refreshes, mutations and filter changes update the one status line.
  useEffect(() => {
    if (tab === "users" && usersQuery.data) setStatus(usersAnnouncement(usersQuery.data.users.length));
    else if (tab === "activity" && activityQuery.data) setStatus(activityAnnouncement(activityQuery.data.events.length));
    else if (tab === "trash" && trashQuery.data) setStatus(trashAnnouncement(trashQuery.data.transactions.length));
    else if (tab === "overview" && metricsQuery.data) setStatus(overviewAnnouncement(metricsQuery.data));
  }, [
    tab,
    usersQuery.data,
    activityQuery.data,
    trashQuery.data,
    metricsQuery.data,
  ]);

  // A refresh that fails while data is on screen reports through a toast
  // instead of replacing the view (the first-load failures are fatal above).
  const seenErrors = useRef({ metrics: 0, users: 0, activity: 0, trash: 0 });
  useEffect(() => {
    const entries = [
      ["metrics", metricsQuery] as const,
      ["users", usersQuery] as const,
      ["activity", activityQuery] as const,
      ["trash", trashQuery] as const,
    ];
    for (const [name, query] of entries) {
      if (query.errorUpdatedAt && query.errorUpdatedAt !== seenErrors.current[name]) {
        seenErrors.current[name] = query.errorUpdatedAt;
        // A failed new activity filter has no data of its own (the
        // placeholder is gone), but it did succeed before, so it toasts
        // like any other failed refresh instead of going fatal.
        if (query.isError && (query.data !== undefined || everSucceededRef.current[name])) {
          showError(query.error);
        }
      }
    }
  }, [
    metricsQuery.errorUpdatedAt,
    metricsQuery.isError,
    metricsQuery.data,
    usersQuery.errorUpdatedAt,
    usersQuery.isError,
    usersQuery.data,
    activityQuery.errorUpdatedAt,
    activityQuery.isError,
    activityQuery.data,
    trashQuery.errorUpdatedAt,
    trashQuery.isError,
    trashQuery.data,
    showError,
  ]);

  // Switching tabs re-reads that section, the way the console always has:
  // the entrance is covered, then the fresh payload lands.
  const firstTab = useRef(true);
  useEffect(() => {
    if (firstTab.current) {
      firstTab.current = false;
      return;
    }
    void activeQuery.refetch({ throwOnError: false });
    // Only the tab change should refetch; the query identities follow it.
  }, [tab]);

  useEffect(() => {
    dismissBootCard(document, window, handover);
    const cleanupIdle = authSession.wireAuthIdleTimer();
    authSession.wireLogoutForm();
    return cleanupIdle;
  }, [authSession, handover]);

  useEffect(() => {
    const onPopState = (): void => {
      const next = tabFromLocation();
      if (next !== tabRef.current) setTab(next);
    };
    window.addEventListener("popstate", onPopState);
    return () => window.removeEventListener("popstate", onPopState);
  }, []);

  useEffect(() => {
    viewEntered.current = true;
  }, []);

  // ── Mutations ──────────────────────────────────────────────────────────────
  const saveUserMutation = useMutation({
    mutationFn: (payload: SaveUserPayload) => api.saveUser(payload),
    retry: false,
    onSuccess: (result: RestartResult, variables) => {
      showToast(
        "success",
        result.restart_required
          ? `Saved ${variables.username}. Restart X-wing to apply LDAP access changes.`
          : `Saved ${variables.username}. Access updated live.`,
      );
      invalidate(USERS_KEY);
      invalidate(METRICS_KEY);
      invalidate(ACTIVITY_KEY);
    },
  });

  const deleteUserMutation = useMutation({
    mutationFn: (username: string) => api.deleteUser(username),
    retry: false,
    onSuccess: (result: RestartResult, username) => {
      showToast(
        "success",
        result.restart_required
          ? `Deleted ${username}. Restart X-wing to apply LDAP access changes.`
          : `Deleted ${username}. Access updated live.`,
      );
      invalidate(USERS_KEY);
      invalidate(METRICS_KEY);
      invalidate(ACTIVITY_KEY);
    },
  });

  const restoreTrashMutation = useMutation({
    mutationFn: (transactionId: string) => api.restoreTrash(transactionId),
    retry: false,
    onSuccess: (result: CountResult) => {
      showToast("success", `${count(result.restored ?? 0, "item")} restored.`);
      invalidate(TRASH_KEY);
      invalidate(METRICS_KEY);
      invalidate(ACTIVITY_KEY);
    },
  });

  const deleteTrashMutation = useMutation({
    mutationFn: (transactionId: string) => api.deleteTrash(transactionId),
    retry: false,
    onSuccess: (result: CountResult) => {
      showToast("success", `${count(result.deleted ?? 0, "trash item")} permanently deleted.`);
      invalidate(TRASH_KEY);
      invalidate(METRICS_KEY);
      invalidate(ACTIVITY_KEY);
    },
  });

  const restoreSelectedMutation = useMutation({
    mutationFn: (transactionIds: string[]) => api.restoreTrashBatch(transactionIds),
    retry: false,
    onSuccess: (result: CountResult) => {
      showToast("success", `${count(result.restored ?? 0, "item")} restored.`);
      invalidate(TRASH_KEY);
      invalidate(METRICS_KEY);
      invalidate(ACTIVITY_KEY);
    },
  });

  const emptyTrashMutation = useMutation({
    mutationFn: () => api.emptyTrash(),
    retry: false,
    onSuccess: (result: CountResult) => {
      showToast("success", `${count(result.deleted ?? 0, "trash item")} permanently deleted.`);
      invalidate(TRASH_KEY);
      invalidate(METRICS_KEY);
      invalidate(ACTIVITY_KEY);
    },
  });

  const purgeMutation = useMutation({
    mutationFn: (olderThanDays: string) => api.purgeActivity(olderThanDays),
    retry: false,
    onSuccess: (result: CountResult) => {
      showToast("success", `Purged ${count(result.deleted ?? 0, "audit event")}.`);
      invalidate(ACTIVITY_KEY);
      invalidate(METRICS_KEY);
    },
  });

  const saveUser = useCallback(
    async (payload: SaveUserPayload): Promise<string | null> => {
      try {
        await saveUserMutation.mutateAsync(payload);
        return null;
      } catch (error) {
        return errorMessage(error, "The user could not be saved.");
      }
    },
    [saveUserMutation],
  );

  const runConfirmed = useCallback(
    async (
      title: string,
      message: string,
      confirmText: string,
      action: () => Promise<unknown>,
    ): Promise<boolean> => {
      if (!(await confirmAction(title, message, confirmText))) return false;
      try {
        await action();
        return true;
      } catch (error) {
        showError(error);
        return false;
      }
    },
    [confirmAction, showError],
  );

  const confirmDeleteUser = useCallback(
    (username: string): void => {
      void runConfirmed(`Remove ${username}?`, "This removes users.yaml permissions and LDAP access.", "Remove user", () =>
        deleteUserMutation.mutateAsync(username),
      );
    },
    [deleteUserMutation, runConfirmed],
  );

  const confirmDeleteTrash = useCallback(
    (transactionId: string): void => {
      // TrashView (the only caller) renders only once this data has loaded.
      const transaction = trashQuery.data!.transactions.find((entry) => entry.transaction_id === transactionId)!;
      void runConfirmed(
        "Delete trash permanently?",
        `${trashPathsPreview(transaction)} will be permanently deleted and cannot be restored.`,
        "Delete permanently",
        () => deleteTrashMutation.mutateAsync(transactionId),
      );
    },
    [deleteTrashMutation, runConfirmed, trashQuery.data],
  );

  const restoreSelectedTrash = useCallback(
    async (transactionIds: string[]): Promise<boolean> => {
      // TrashView (the only caller) renders only once this data has loaded.
      const transactions = trashQuery.data!.transactions;
      const selectedTransactions = transactions.filter((transaction) =>
        transactionIds.includes(transaction.transaction_id),
      );
      const items = selectedTransactions.reduce((total, transaction) => total + transaction.items.length, 0);
      return runConfirmed(
        `Restore ${count(selectedTransactions.length, "selected transaction")}?`,
        `Restore ${count(items, "deleted item")} now.`,
        "Restore selected",
        () => restoreSelectedMutation.mutateAsync(transactionIds),
      );
    },
    [restoreSelectedMutation, runConfirmed, trashQuery.data],
  );

  const confirmEmptyTrash = useCallback((): void => {
    const transactions = trashQuery.data!.transactions;
    const items = transactions.reduce((total, transaction) => total + transaction.items.length, 0);
    void runConfirmed(
      "Empty trash permanently?",
      `Permanently delete ${count(items, "trashed item")}.`,
      "Empty trash",
      () => emptyTrashMutation.mutateAsync(),
    );
  }, [emptyTrashMutation, runConfirmed, trashQuery.data]);

  const confirmPurge = useCallback(
    (olderThanDays: string): void => {
      void (async () => {
        const purged = await runConfirmed(
          "Purge audit history?",
          "Matching audit events will be permanently deleted.",
          "Purge history",
          () => purgeMutation.mutateAsync(olderThanDays),
        );
        // A purge goes back to the unfiltered view, the way a reload did.
        if (purged) setAppliedFilters({ ...DEFAULT_ACTIVITY_FILTERS });
      })();
    },
    [purgeMutation, runConfirmed],
  );

  const restoreTrash = useCallback(
    (transactionId: string): void => {
      void (async () => {
        try {
          await restoreTrashMutation.mutateAsync(transactionId);
        } catch (error) {
          showError(error);
        }
      })();
    },
    [restoreTrashMutation, showError],
  );

  // ── Navigation ─────────────────────────────────────────────────────────────
  /** SPA links keep real hrefs: a modifier-click or middle-click must reach
   *  the browser instead of the in-app path, so a new tab still works. */
  const spaClick = (event: React.MouseEvent): boolean => {
    if (event.metaKey || event.ctrlKey || event.shiftKey || event.altKey || event.button !== 0) return false;
    event.preventDefault();
    return true;
  };

  const selectTab = useCallback((event: React.MouseEvent<HTMLAnchorElement>, next: string): void => {
    if (!spaClick(event)) return;
    if (next === tabRef.current) return;
    history.pushState(null, "", `?tab=${next}`);
    setTab(next);
  }, []);

  /** Fade the console out, then hand over to the file browser. */
  const leaveTo = useCallback(
    (event: React.MouseEvent<HTMLElement>, href: string): void => {
      if (event.metaKey || event.ctrlKey || event.shiftKey || event.altKey || event.button !== 0) return;
      event.preventDefault();
      if (leaving) return;
      markHandover();
      setLeaving(true);
      window.setTimeout(() => location.assign(href), reduced ? 0 : 170);
    },
    [leaving, reduced],
  );

  // ── Render ─────────────────────────────────────────────────────────────────
  if (fatal !== null) {
    return (
      <div className="admin-fatal" role="alert">
        <strong>Admin console unavailable</strong>
        <span>{fatal}</span>
        <Button component="a" href="/" variant="default">
          Return to files
        </Button>
      </div>
    );
  }

  const shownDialog = dialog ?? lastDialog.current;
  // While a new filter loads (or after it fails), the previous activity
  // payload stays on screen, marked as previous data in the view.
  const shownActivity = activityQuery.data ?? lastActivityRef.current;
  const loading = activeQuery.data === undefined && !(tab === "activity" && shownActivity);

  return (
    <m.div
      className={`admin-shell${dialog ? " modal-open" : ""}`}
      initial={reduced ? false : { opacity: 0, y: 6 }}
      animate={leaving ? { opacity: 0, y: -5 } : { opacity: 1, y: 0 }}
      transition={
        reduced ? { duration: 0 } : leaving ? SHELL_LEAVE : handover ? { duration: 0.17, ease: EASE } : SHELL_ENTER
      }
    >
      <AppHeader
        context="ADMIN"
        user={bootstrap.user}
        isAdmin
        currentPage="admin"
        onBrandClick={(event) => leaveTo(event, "/")}
        onAccountLinkClick={(event) => {
          const anchor = event.currentTarget as HTMLAnchorElement;
          if (anchor.getAttribute("href") === "/") leaveTo(event, "/");
        }}
      />
      <main id="admin-main" className="admin-main">
        <div className="admin-heading">
          <p className="eyebrow">CONTROL PLANE</p>
          <Title order={1}>Workspace administration</Title>
          <Text className="lede" c="dimmed">
            Manage user access, activity, and recoverable storage.
          </Text>
        </div>
        <nav className="admin-tabs" aria-label="Admin sections">
          {TABS.map((entry) => (
            <a
              key={entry.id}
              className={`admin-tab${entry.id === tab ? " active" : ""}`}
              href={`?tab=${entry.id}`}
              aria-current={entry.id === tab ? "page" : undefined}
              onClick={(event) => selectTab(event, entry.id)}
            >
              {entry.label}
            </a>
          ))}
        </nav>
        <m.section
          id="admin-view"
          key={tab}
          className="admin-view"
          initial={reduced || !viewEntered.current ? false : VIEW_FROM}
          animate={{ opacity: 1, y: 0 }}
          transition={reduced ? { duration: 0 } : VIEW_ENTER}
        >
          {loading ? (
            <LoadingCard />
          ) : tab === "users" && usersQuery.data ? (
            <UsersView
              users={usersQuery.data.users}
              defaultPermissions={usersQuery.data.default}
              ldapConfigured={bootstrap.ldapConfigured}
              saving={saveUserMutation.isPending}
              onSave={saveUser}
              onDelete={confirmDeleteUser}
            />
          ) : tab === "activity" && shownActivity ? (
            <ActivityView
              events={shownActivity.events}
              summary={shownActivity.summary}
              filters={appliedFilters}
              purging={purgeMutation.isPending}
              previousData={activityQuery.isPlaceholderData || activityQuery.data === undefined}
              onFilterSubmit={(next) => {
                setAppliedFilters(next);
                if (
                  next.username === appliedFilters.username &&
                  next.since === appliedFilters.since &&
                  next.scope === appliedFilters.scope
                ) {
                  void activityQuery.refetch({ throwOnError: false });
                }
              }}
              onPurge={confirmPurge}
            />
          ) : tab === "trash" && trashQuery.data ? (
            <TrashView
              trash={trashQuery.data.transactions}
              onRestore={restoreTrash}
              onDelete={confirmDeleteTrash}
              onRestoreSelected={restoreSelectedTrash}
              onEmptyTrash={confirmEmptyTrash}
              onRefresh={() => void trashQuery.refetch({ throwOnError: false })}
            />
          ) : (
            // The loading gate above covers every tab whose data is absent,
            // so reaching here means the overview payload is on screen.
            <OverviewView metrics={metricsQuery.data!} />
          )}
        </m.section>
        <p id="admin-status" className="sr-only" role="status">
          {status}
        </p>
      </main>

      <div className="notify-rail admin-toast-rail">
        <AnimatePresence initial={false} mode="popLayout">
          {toast ? (
            <m.div
              key={toast.id}
              className={`toast ${toast.kind}`}
              role={toast.kind === "error" ? "alert" : "status"}
              initial={reduced ? false : { opacity: 0, y: 8 }}
              animate={{ opacity: 1, y: 0, transition: reduced ? { duration: 0 } : TOAST_ENTER }}
              exit={{ opacity: 0, y: 6, transition: reduced ? { duration: 0 } : TOAST_EXIT }}
            >
              <span className="toast-icon">
                {toast.kind === "error" ? (
                  <IconAlertCircle size={14} stroke={1.8} aria-hidden />
                ) : (
                  <IconCheck size={14} stroke={1.8} aria-hidden />
                )}
              </span>
              <span className="toast-message">{toast.message}</span>
              {toast.kind === "error" ? (
                <ActionIcon
                  variant="subtle"
                  color="gray"
                  size="sm"
                  aria-label="Dismiss"
                  onClick={() => setToast(null)}
                >
                  <IconX size={14} stroke={1.8} aria-hidden />
                </ActionIcon>
              ) : (
                <span
                  className="toast-timer"
                  aria-hidden="true"
                  style={{ animationDuration: `${FEEDBACK_DURATION_MS}ms` }}
                />
              )}
            </m.div>
          ) : null}
        </AnimatePresence>
      </div>

      <Modal
        opened={dialog !== null}
        // Mantine only invokes this while opened (overlay click or Escape);
        // during the exit it retains this closure, so a dialog is present.
        onClose={() => closeDialog(dialog!, false)}
        lockScroll={false}
        centered
        withCloseButton={false}
        title={shownDialog ? <span id="admin-dialog-title">{shownDialog.title}</span> : undefined}
        aria-label={shownDialog?.title}
      >
        {shownDialog ? (
          <form
            className="modal"
            onSubmit={(event) => {
              event.preventDefault();
              closeDialog(shownDialog, true);
            }}
          >
            <Text id="admin-dialog-description" size="sm" c="dimmed">
              {shownDialog.message}
            </Text>
            <Group justify="flex-end" gap="sm" className="modal-actions">
              <Button
                type="button"
                variant="default"
                className="button"
                data-autofocus=""
                autoFocus
                onClick={() => closeDialog(shownDialog, false)}
              >
                Cancel
              </Button>
              <Button type="submit" color="red" className="button danger">
                {shownDialog.confirmText}
              </Button>
            </Group>
          </form>
        ) : null}
      </Modal>
    </m.div>
  );
}

export default AdminConsole;
