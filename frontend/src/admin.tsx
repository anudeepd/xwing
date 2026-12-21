import {
  ActionIcon,
  AppShell,
  Box,
  Button,
  Drawer,
  Group,
  Paper,
  Skeleton,
  Stack,
  Tabs,
  Text,
  Title,
  Tooltip,
  VisuallyHidden,
} from "@mantine/core";
import { IconArrowLeft, IconMenu2 } from "@tabler/icons-react";
import { keepPreviousData, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type MouseEvent as ReactMouseEvent,
} from "react";
import * as m from "motion/react-m";
import { createRoot, type Root } from "react-dom/client";
import { AppProviders } from "./providers";
import { AppNavbar } from "./components/app-navbar";
import { MotionPress } from "./components/ui";
import { tabSwap } from "./components/ui/motion";
import { ThemeToggle } from "./color-scheme-switch";
import { consumeHandover, dismissBootCard, markHandover } from "./shared.js";
import { renderStartupError } from "./startup-error";
import { OverviewView } from "./screens/admin/overview";
import { UsersView } from "./screens/admin/users-view";
import { ActivityView } from "./screens/admin/activity-view";
import { TrashView } from "./screens/admin/trash-view";
import {
  activityQueryString,
  adminApi,
  authSession,
  errorMessage,
  notifyError,
} from "./screens/admin/api";
import { drawerLeftTransition } from "./theme";
import {
  DEFAULT_FILTERS,
  TAB_LABELS,
  TAB_NAMES,
  type ActivityFilters,
  type ActivityPayload,
  type AdminBootstrap,
  type AdminTab,
  type Metrics,
  type TrashPayload,
  type UsersPayload,
} from "./screens/admin/types";

function tabFromLocation(): AdminTab {
  const requested = new URLSearchParams(location.search).get("tab");
  return TAB_NAMES.find((name) => name === requested) ?? "overview";
}

function count(value: number, noun: string): string {
  return `${value} ${noun}${value === 1 ? "" : "s"}`;
}

const overviewAnnouncement = (metrics: Metrics): string =>
  `Overview loaded: ${count(metrics.configured_users, "user")}, ${count(metrics.activity_events, "event")}, ${count(metrics.storage.files, "file")}.`;
const usersAnnouncement = (total: number): string =>
  `Users loaded: ${count(total, "configured user")}.`;
const activityAnnouncement = (total: number): string =>
  `Activity loaded: ${count(total, "event")}.`;
const trashAnnouncement = (total: number): string =>
  `Trash loaded: ${count(total, "transaction")}.`;

function ViewSkeleton({ rows = 6 }: { rows?: number }): React.JSX.Element {
  return (
    <Stack gap="lg" aria-busy="true">
      <Skeleton height={36} width={360} radius="sm" />
      <Paper className="xw-console-card" radius={12} p="lg">
        <Stack gap="sm">
          <Skeleton height={20} radius="sm" />
          {Array.from({ length: rows }, (_, index) => (
            <Skeleton key={index} height={44} radius="sm" />
          ))}
        </Stack>
      </Paper>
    </Stack>
  );
}

function AdminApp({ bootstrap }: { bootstrap: AdminBootstrap }): React.JSX.Element {
  const queryClient = useQueryClient();
  const [tab, setTab] = useState<AdminTab>(tabFromLocation);
  const [navOpen, setNavOpen] = useState(false);
  const [filters, setFilters] = useState<ActivityFilters>({ ...DEFAULT_FILTERS });
  const [status, setStatus] = useState("");
  const [fatal, setFatal] = useState<string | null>(null);
  const [handover] = useState(() => consumeHandover());
  const leavingRef = useRef(false);
  const bootedRef = useRef(false);
  const notifiedErrors = useRef(new Set<unknown>());
  const logoutRef = useRef<HTMLFormElement>(null);

  const metricsQuery = useQuery({
    queryKey: ["admin", "metrics"],
    queryFn: () => adminApi<Metrics>("/api/admin/metrics"),
  });
  const usersQuery = useQuery({
    queryKey: ["admin", "users"],
    queryFn: () => adminApi<UsersPayload>("/api/admin/users"),
  });
  const trashQuery = useQuery({
    queryKey: ["admin", "trash"],
    queryFn: () => adminApi<TrashPayload>("/api/admin/trash", { cache: "no-store" }),
  });
  const activityQuery = useQuery({
    queryKey: ["admin", "activity", filters],
    queryFn: () => adminApi<ActivityPayload>(activityQueryString(filters)),
    placeholderData: keepPreviousData,
  });
  const [lastActivity, setLastActivity] = useState<ActivityPayload | null>(null);
  useEffect(() => {
    if (activityQuery.data) setLastActivity(activityQuery.data);
  }, [activityQuery.data]);

  useEffect(() => {
    dismissBootCard(document, window, handover);
    const cleanupIdle = authSession.wireAuthIdleTimer();
    authSession.wireLogoutForm();
    return cleanupIdle;
  }, [handover]);

  const allLoaded = Boolean(
    metricsQuery.data && usersQuery.data && trashQuery.data && activityQuery.data,
  );
  useEffect(() => {
    if (allLoaded) bootedRef.current = true;
  }, [allLoaded]);

  const bootError = bootedRef.current
    ? null
    : (metricsQuery.error ?? usersQuery.error ?? trashQuery.error ?? activityQuery.error);
  useEffect(() => {
    if (bootError) setFatal(errorMessage(bootError));
  }, [bootError]);

  useEffect(() => {
    if (!bootedRef.current) return;
    for (const error of [
      metricsQuery.error,
      usersQuery.error,
      trashQuery.error,
      activityQuery.error,
    ]) {
      if (error && !notifiedErrors.current.has(error)) {
        notifiedErrors.current.add(error);
        notifyError(error);
      }
    }
  }, [metricsQuery.error, usersQuery.error, trashQuery.error, activityQuery.error]);

  useEffect(() => {
    if (tab === "overview" && metricsQuery.data) setStatus(overviewAnnouncement(metricsQuery.data));
    else if (tab === "users" && usersQuery.data)
      setStatus(usersAnnouncement(usersQuery.data.users.length));
    else if (tab === "activity" && activityQuery.data)
      setStatus(activityAnnouncement(activityQuery.data.events.length));
    else if (tab === "trash" && trashQuery.data)
      setStatus(trashAnnouncement(trashQuery.data.transactions.length));
  }, [tab, metricsQuery.data, usersQuery.data, activityQuery.data, trashQuery.data]);

  const refreshTab = useCallback(
    (next: AdminTab) => {
      const key = next === "overview" ? "metrics" : next;
      void queryClient.invalidateQueries({ queryKey: ["admin", key] });
    },
    [queryClient],
  );

  useEffect(() => {
    const onPopState = (): void => {
      const next = tabFromLocation();
      setTab(next);
      refreshTab(next);
    };
    window.addEventListener("popstate", onPopState);
    return () => window.removeEventListener("popstate", onPopState);
  }, [refreshTab]);

  const selectTab = (next: AdminTab): void => {
    setNavOpen(false);
    if (next === tab) return;
    history.pushState(null, "", `?tab=${next}`);
    setTab(next);
    refreshTab(next);
  };

  const applyFilters = useCallback(
    (next: ActivityFilters) => {
      if (
        next.username === filters.username &&
        next.since === filters.since &&
        next.scope === filters.scope
      ) {
        void activityQuery.refetch();
        return;
      }
      setFilters({ ...next });
    },
    [activityQuery, filters],
  );

  const resetFilters = useCallback(() => setFilters({ ...DEFAULT_FILTERS }), []);

  const leaveTo = useCallback((event: ReactMouseEvent<HTMLElement>, href: string) => {
    if (event.metaKey || event.ctrlKey || event.shiftKey || event.altKey || event.button !== 0)
      return;
    event.preventDefault();
    if (leavingRef.current) return;
    leavingRef.current = true;
    markHandover();
    location.assign(href);
  }, []);

  const signOut = (): void => {
    const form = logoutRef.current;
    if (!form) return;
    if (typeof form.requestSubmit === "function") form.requestSubmit();
    else form.submit();
  };

  if (fatal) {
    return (
      <Box bg="var(--xw-bg)" mih="100dvh" className="admin-fatal">
        <Stack align="center" justify="center" gap="sm" p="xl" mih="100dvh" role="alert">
          <Title order={2} fz={20} fw={700} lh={1.25}>
            Admin console unavailable
          </Title>
          <Text c="var(--xw-text-muted)" ta="center">
            {fatal}
          </Text>
          <Button component="a" href="/" variant="default" className="xw-default-control" mt="sm">
            Return to files
          </Button>
        </Stack>
      </Box>
    );
  }

  const activity = activityQuery.data ?? lastActivity;

  const storage = metricsQuery.data
    ? {
        files: metricsQuery.data.storage.files,
        bytes: metricsQuery.data.storage.bytes,
        ...(metricsQuery.data.volume
          ? {
              capacityBytes: metricsQuery.data.volume.total_bytes,
              availableBytes: metricsQuery.data.volume.available_bytes,
            }
          : {}),
      }
    : undefined;

  const onNav = (
    target: "files" | "transfers" | "admin",
    event: ReactMouseEvent<HTMLElement>,
  ): void => {
    if (target === "admin") {
      event.preventDefault();
      setNavOpen(false);
      return;
    }
    setNavOpen(false);
    leaveTo(event, target === "transfers" ? "/?transfers=1" : "/");
  };

  return (
    <>
      <form ref={logoutRef} id="logout-form" method="post" action="/_auth/logout" hidden />
      <AppShell
        layout="alt"
        header={{ height: { base: 52, sm: 60 } }}
        navbar={{ width: 220, breakpoint: "md", collapsed: { mobile: !navOpen } }}
        padding={0}
        h="100dvh"
        className="xw-admin-shell"
        styles={{
          root: { background: "var(--xw-bg)", height: "100dvh" },
          header: {
            background: "var(--xw-panel)",
            borderBottom: "1px solid var(--xw-divider)",
            zIndex: 200,
          },
          navbar: {
            background: "var(--xw-panel)",
            borderRight: "1px solid var(--xw-divider)",
            zIndex: 200,
          },
          main: {
            background: "var(--xw-bg)",
            height: "100dvh",
            overflowY: "auto",
          },
        }}
      >
        <AppShell.Header>
          <Group h="100%" px={{ base: 12, sm: 24 }} gap={8} wrap="nowrap">
            <ActionIcon
              hiddenFrom="md"
              variant="subtle"
              color="gray"
              size={34}
              aria-label="Open navigation"
              onClick={() => setNavOpen(true)}
            >
              <IconMenu2 size={16} stroke={1.6} aria-hidden />
            </ActionIcon>
            <Group gap="sm" wrap="nowrap" miw={0} flex={1}>
              <Title order={1} fz={{ base: 15, sm: 16 }} fw={700} lh={1.25}>
                Admin Console
              </Title>
            </Group>
            <Group gap={6} wrap="nowrap" ml="auto">
              <ThemeToggle size={34} />
              <Box visibleFrom="sm">
                <MotionPress>
                  <Button
                    component="a"
                    href="/"
                    variant="default"
                    size="sm"
                    h={34}
                    className="xw-default-control"
                    leftSection={<IconArrowLeft size={15} stroke={1.6} aria-hidden />}
                    onClick={(event) => leaveTo(event, "/")}
                  >
                    Back to files
                  </Button>
                </MotionPress>
              </Box>
              <Box hiddenFrom="sm">
                <Tooltip label="Back to files" withArrow openDelay={400} closeDelay={100}>
                  <ActionIcon
                    component="a"
                    href="/"
                    variant="default"
                    size={34}
                    className="xw-default-control"
                    aria-label="Back to files"
                    onClick={(event) => leaveTo(event, "/")}
                  >
                    <IconArrowLeft size={15} stroke={1.6} aria-hidden />
                  </ActionIcon>
                </Tooltip>
              </Box>
            </Group>
          </Group>
        </AppShell.Header>

        <AppShell.Navbar p={0} withBorder={false} aria-label="Admin sections" visibleFrom="md">
          <AppNavbar
            userName={bootstrap.user}
            authenticated
            isAdmin
            active="admin"
            storage={storage}
            onNavigate={onNav}
            onSignOut={signOut}
          />
        </AppShell.Navbar>

        <AppShell.Main id="admin-main">
          <Box maw={1320} mx="auto" p={{ base: 14, sm: 24 }} w="100%">
            <Tabs
              classNames={{ list: "xw-tabs-list", tab: "xw-tab", panel: "xw-tabs-panel" }}
              value={tab}
              onChange={(value) => {
                if (value && (TAB_NAMES as string[]).includes(value)) selectTab(value as AdminTab);
              }}
              className="xw-admin-tabs"
            >
              <Tabs.List aria-label="Admin sections">
                {TAB_NAMES.map((name) => (
                  <Tabs.Tab key={name} value={name}>
                    {TAB_LABELS[name]}
                  </Tabs.Tab>
                ))}
              </Tabs.List>
              <Tabs.Panel value={tab}>
                <Box mt={{ base: 12, sm: "lg" }} id="admin-view">
                  <m.div key={tab} {...tabSwap}>
                    {tab === "overview" ? (
                      <OverviewView metrics={metricsQuery.data} />
                    ) : tab === "users" ? (
                      usersQuery.data ? (
                        <UsersView
                          users={usersQuery.data.users}
                          defaultPermissions={usersQuery.data.default}
                        />
                      ) : (
                        <ViewSkeleton />
                      )
                    ) : tab === "activity" ? (
                      activity ? (
                        <ActivityView
                          events={activity.events}
                          summary={activity.summary}
                          filters={filters}
                          onApplyFilters={applyFilters}
                          onResetFilters={resetFilters}
                          onRefresh={() => refreshTab("activity")}
                          error={activityQuery.isError ? errorMessage(activityQuery.error) : null}
                          onRetry={() => void activityQuery.refetch()}
                        />
                      ) : (
                        <ViewSkeleton rows={8} />
                      )
                    ) : trashQuery.data ? (
                      <TrashView transactions={trashQuery.data.transactions} />
                    ) : (
                      <ViewSkeleton />
                    )}
                  </m.div>
                </Box>
              </Tabs.Panel>
            </Tabs>
            <VisuallyHidden id="admin-status" role="status" aria-live="polite">
              {status}
            </VisuallyHidden>
          </Box>
        </AppShell.Main>
      </AppShell>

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
          <Drawer.Title>Workspace administration</Drawer.Title>
        </VisuallyHidden>
        <Box component="nav" aria-label="Admin sections" h="100%">
          <AppNavbar
            userName={bootstrap.user}
            authenticated
            isAdmin
            active="admin"
            storage={storage}
            onNavigate={onNav}
            onSignOut={signOut}
            onClose={() => setNavOpen(false)}
          />
        </Box>
      </Drawer>
    </>
  );
}

const bootstrapNode = document.getElementById("admin-bootstrap");
const adminRoot = document.getElementById("admin-root");
declare global {
  interface Window {
    __xwingAdminRoot?: Root;
  }
}
if (bootstrapNode?.textContent && adminRoot) {
  window.__xwingAdminRoot?.unmount();
  try {
    const bootstrap = JSON.parse(bootstrapNode.textContent) as AdminBootstrap;
    const root = createRoot(adminRoot);
    window.__xwingAdminRoot = root;
    root.render(
      <AppProviders>
        <AdminApp bootstrap={bootstrap} />
      </AppProviders>,
    );
  } catch (error) {
    dismissBootCard();
    renderStartupError(adminRoot, errorMessage(error), () => location.reload());
  }
}
