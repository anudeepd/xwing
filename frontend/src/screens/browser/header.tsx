import {
  ActionIcon,
  Box,
  Breadcrumbs,
  Button,
  Group,
  SegmentedControl,
  Text,
  TextInput,
  Tooltip,
  VisuallyHidden,
} from "@mantine/core";
import { useMediaQuery } from "@mantine/hooks";
import {
  IconFolderPlus,
  IconLayoutGrid,
  IconLayoutList,
  IconMenu2,
  IconSearch,
  IconX,
} from "@tabler/icons-react";
import type React from "react";
import { ThemeToggle } from "../../color-scheme-switch";
import { modKeyLabel } from "../../platform";
import type { Breadcrumb } from "../../types";
import type { ViewMode } from "./view";
import { MotionPress } from "../../components/ui";
import { UploadControl } from "./uploads";

export interface BrowserHeaderProps {
  breadcrumbs: Breadcrumb[];
  folderName: string;
  query: string;
  onQueryChange: (value: string) => void;
  searchRef: React.RefObject<HTMLInputElement | null>;
  view: ViewMode;
  onViewChange: (value: ViewMode) => void;
  onNewFolder: () => void;
  onUploadFiles: () => void;
  onUploadFolder?: () => void;
  canWrite: boolean;
  policyHint: string | undefined;
  navOpen: boolean;
  onToggleNav: () => void;
  onCrumbClick: (event: React.MouseEvent, path: string) => void;
}

/** The server calls the root crumb "Home"; DESIGN.md renders it "Root". */
export function crumbLabel(name: string, path: string): string {
  return path === "/" || !name ? "Root" : name;
}

function modShortcut(key: string): string {
  const mod = modKeyLabel();
  return mod === "⌘" ? `${mod}${key}` : `${mod}+${key}`;
}

function SearchField({
  query,
  onQueryChange,
  searchRef,
  compact = false,
}: {
  query: string;
  onQueryChange: (value: string) => void;
  searchRef: React.RefObject<HTMLInputElement | null>;
  compact?: boolean;
}): React.JSX.Element {
  return (
    <Box component="search" aria-label="Filter files" w="100%">
      <Tooltip
        label={`Filter files (/) · ${modShortcut("K")}`}
        withArrow
        openDelay={400}
        closeDelay={100}
      >
        <Box
          w="100%"
          style={{ cursor: "text" }}
          onClick={(event) => {
            if (!(event.target instanceof Element && event.target.closest("button"))) {
              searchRef.current?.focus();
            }
          }}
        >
          <TextInput
            ref={searchRef}
            type="search"
            name="filter"
            value={query}
            onChange={(event) => onQueryChange(event.currentTarget.value)}
            onKeyDown={(event) => {
              if (event.key !== "Escape") return;
              event.preventDefault();
              onQueryChange("");
              event.currentTarget.blur();
            }}
            placeholder="Filter files…"
            aria-label="Filter files"
            autoComplete="off"
            autoCapitalize="none"
            spellCheck={false}
            size="sm"
            radius="md"
            w="100%"
            h={compact ? 36 : { base: 38, md: 36 }}
            leftSection={<IconSearch size={15} stroke={1.6} aria-hidden />}
            leftSectionPointerEvents="none"
            leftSectionWidth={34}
            rightSectionWidth={34}
            rightSection={
              query ? (
                <Tooltip label="Clear filter (Esc)" withArrow openDelay={400} closeDelay={100}>
                  <ActionIcon
                    variant="subtle"
                    color="gray"
                    size="sm"
                    aria-label="Clear filter"
                    onClick={(event) => {
                      event.stopPropagation();
                      onQueryChange("");
                    }}
                  >
                    <IconX size={14} aria-hidden />
                  </ActionIcon>
                </Tooltip>
              ) : null
            }
          />
        </Box>
      </Tooltip>
    </Box>
  );
}

function BreadcrumbTrail({
  breadcrumbs,
  onCrumbClick,
  compact = false,
  single = false,
}: {
  breadcrumbs: Breadcrumb[];
  onCrumbClick: BrowserHeaderProps["onCrumbClick"];
  compact?: boolean;
  single?: boolean;
}): React.JSX.Element {
  const currentPath = breadcrumbs[breadcrumbs.length - 1]?.path;
  const collapsed = !compact && breadcrumbs.length > 3;
  const visible = single
    ? breadcrumbs.slice(-1)
    : compact
      ? breadcrumbs.slice(-2)
      : collapsed
        ? [breadcrumbs[0]!, ...breadcrumbs.slice(-2)]
        : breadcrumbs;

  const nodes: React.ReactNode[] = [];
  visible.forEach((crumb, index) => {
    if (collapsed && index === 1) {
      nodes.push(
        <span key="crumb-ellipsis" className="xw-crumb-ellipsis" aria-hidden="true">
          …
        </span>,
      );
    }
    const current = crumb.path === currentPath;
    const label = crumbLabel(crumb.name, crumb.path);
    nodes.push(
      current ? (
        <Text
          key={crumb.path}
          className="xw-crumb-current"
          fz={compact ? 13 : 14}
          fw={600}
          c="var(--xw-text)"
          truncate
          miw={0}
          maw={compact ? 200 : 260}
        >
          {label}
        </Text>
      ) : (
        <Box
          key={crumb.path}
          component="a"
          href={crumb.path}
          className="xw-crumb-link"
          fz={compact ? 13 : 14}
          onClick={(event: React.MouseEvent) => onCrumbClick(event, crumb.path)}
        >
          <span className="xw-crumb-text">{label}</span>
        </Box>
      ),
    );
  });

  return (
    <Breadcrumbs
      component="nav"
      aria-label="Breadcrumb"
      separator="/"
      separatorMargin={6}
      styles={{
        root: {
          flexWrap: "nowrap",
          minWidth: 0,
          maxWidth: "100%",
          overflow: "hidden",
        },
        separator: {
          color: "var(--xw-text-muted)",
          fontFamily: "var(--xw-mono)",
          fontSize: 12,
          flex: "0 0 auto",
        },
      }}
    >
      {nodes}
    </Breadcrumbs>
  );
}

function ViewToggle({
  view,
  onViewChange,
  height,
}: {
  view: ViewMode;
  onViewChange: (value: ViewMode) => void;
  height: number;
}): React.JSX.Element {
  return (
    <SegmentedControl
      size="xs"
      h={height}
      classNames={{
        root: "xw-segmented",
        indicator: "xw-segmented-indicator",
        label: "xw-segmented-label",
      }}
      value={view}
      onChange={(value) => {
        if (value === "list" || value === "grid") onViewChange(value);
      }}
      aria-label="View mode"
      data={[
        {
          value: "list",
          label: (
            <Tooltip label="List view" withArrow openDelay={400} closeDelay={100}>
              <span className="xw-segment-icon">
                <IconLayoutList size={15} stroke={1.6} aria-hidden />
                <VisuallyHidden>List</VisuallyHidden>
              </span>
            </Tooltip>
          ),
        },
        {
          value: "grid",
          label: (
            <Tooltip label="Grid view" withArrow openDelay={400} closeDelay={100}>
              <span className="xw-segment-icon">
                <IconLayoutGrid size={15} stroke={1.6} aria-hidden />
                <VisuallyHidden>Grid</VisuallyHidden>
              </span>
            </Tooltip>
          ),
        },
      ]}
    />
  );
}

export function BrowserHeader({
  breadcrumbs,
  folderName,
  query,
  onQueryChange,
  searchRef,
  view,
  onViewChange,
  onNewFolder,
  onUploadFiles,
  onUploadFolder,
  canWrite,
  policyHint,
  navOpen,
  onToggleNav,
  onCrumbClick,
}: BrowserHeaderProps): React.JSX.Element {
  const compactCrumbs = useMediaQuery("(max-width: 79.99em)", false);
  const narrowTopbar = useMediaQuery("(max-width: 47.99em)", false);
  return (
    <>
      {/* Desktop & tablet top bar */}
      <Group
        className="xw-browser-topbar"
        h={60}
        px={24}
        gap="md"
        wrap="nowrap"
        justify="space-between"
        visibleFrom="sm"
      >
        <Group gap="sm" wrap="nowrap" miw={0} flex={1}>
          <Tooltip label="Toggle navigation" withArrow openDelay={400} closeDelay={100}>
            <ActionIcon
              hiddenFrom="md"
              variant="subtle"
              color="gray"
              size={36}
              aria-label="Toggle navigation"
              aria-expanded={navOpen}
              onClick={onToggleNav}
            >
              <IconMenu2 size={17} stroke={1.6} aria-hidden />
            </ActionIcon>
          </Tooltip>
          <BreadcrumbTrail
            breadcrumbs={breadcrumbs}
            onCrumbClick={onCrumbClick}
            compact={compactCrumbs}
            single={narrowTopbar}
          />
        </Group>

        <Group gap={8} wrap="nowrap" justify="flex-end" flex="0 1 auto" miw={0}>
          <Box miw={120} maw={220} flex="1 1 180px">
            <SearchField query={query} onQueryChange={onQueryChange} searchRef={searchRef} />
          </Box>
          <ViewToggle view={view} onViewChange={onViewChange} height={36} />
          <ThemeToggle size={36} />
          <Box visibleFrom="lg">
            <MotionPress>
              <Button
                variant="default"
                size="sm"
                h={36}
                leftSection={<IconFolderPlus size={15} stroke={1.6} aria-hidden />}
                disabled={!canWrite}
                aria-describedby={!canWrite ? policyHint : undefined}
                onClick={onNewFolder}
                className="xw-default-control"
              >
                New folder
              </Button>
            </MotionPress>
          </Box>
          <Box hiddenFrom="lg" visibleFrom="sm">
            <MotionPress>
              <ActionIcon
                variant="default"
                size={36}
                aria-label="New folder"
                disabled={!canWrite}
                aria-describedby={!canWrite ? policyHint : undefined}
                onClick={onNewFolder}
                className="xw-default-control"
              >
                <IconFolderPlus size={15} stroke={1.6} aria-hidden />
              </ActionIcon>
            </MotionPress>
          </Box>
          <Box visibleFrom="md">
            <UploadControl
              size={36}
              canWrite={canWrite}
              policyHint={policyHint}
              onUploadFiles={onUploadFiles}
              onUploadFolder={onUploadFolder}
            />
          </Box>
          <Box hiddenFrom="md" visibleFrom="sm">
            <UploadControl
              compact
              size={36}
              canWrite={canWrite}
              policyHint={policyHint}
              onUploadFiles={onUploadFiles}
              onUploadFolder={onUploadFolder}
            />
          </Box>
        </Group>
      </Group>

      {/* Mobile top bar (52px, 34px controls, menu, logo + folder, theme, new folder, upload) */}
      <Group
        className="xw-mobile-topbar"
        h={52}
        px={12}
        gap={6}
        wrap="nowrap"
        justify="space-between"
        hiddenFrom="sm"
      >
        <Group gap={8} wrap="nowrap" miw={0}>
          <Tooltip label="Toggle navigation" withArrow openDelay={400} closeDelay={100}>
            <ActionIcon
              variant="subtle"
              color="gray"
              size={34}
              aria-label="Toggle navigation"
              aria-expanded={navOpen}
              onClick={onToggleNav}
            >
              <IconMenu2 size={17} stroke={1.6} aria-hidden />
            </ActionIcon>
          </Tooltip>
          <span className="xw-mobile-logo">
            <svg className="brand-mark" viewBox="0 0 200 200" role="img" aria-label="X-wing logo">
              <rect x="6" y="6" width="188" height="188" rx="36" />
              <g fill="none" strokeLinecap="round" strokeLinejoin="round">
                <polygon points="71,78 23,48 15,100 23,152 71,122" />
                <polyline points="71,78 30,100 71,122" />
                <polygon points="129,78 177,48 185,100 177,152 129,122" />
                <polyline points="129,78 170,100 129,122" />
                <path d="m71 78 15 8m-15 36 15-8m43-36-15 8m15 36-15-8" />
                <circle cx="100" cy="100" r="20" />
                <circle cx="100" cy="100" r="13" />
              </g>
              <circle className="brand-core" cx="100" cy="100" r="4.5" />
            </svg>
          </span>
          <Text fz={15} fw={700} lh={1.25} c="var(--xw-text)" truncate miw={0}>
            {folderName}
          </Text>
        </Group>
        <Group gap={6} wrap="nowrap">
          <ThemeToggle size={34} />
          <Tooltip label="New folder" withArrow openDelay={400} closeDelay={100}>
            <ActionIcon
              variant="default"
              size={34}
              aria-label="New folder"
              disabled={!canWrite}
              aria-describedby={!canWrite ? policyHint : undefined}
              onClick={onNewFolder}
              className="xw-default-control"
            >
              <IconFolderPlus size={15} stroke={1.6} aria-hidden />
            </ActionIcon>
          </Tooltip>
          <UploadControl
            compact
            size={34}
            canWrite={canWrite}
            policyHint={policyHint}
            onUploadFiles={onUploadFiles}
            onUploadFolder={onUploadFolder}
          />
        </Group>
      </Group>
    </>
  );
}

/** Filter + compact breadcrumbs under the 52px mobile top bar. */
export function BrowserMobileFilters({
  breadcrumbs,
  query,
  onQueryChange,
  searchRef,
  onCrumbClick,
}: Pick<
  BrowserHeaderProps,
  "breadcrumbs" | "query" | "onQueryChange" | "searchRef" | "onCrumbClick"
>): React.JSX.Element {
  return (
    <div className="xw-mobile-filters">
      <SearchField query={query} onQueryChange={onQueryChange} searchRef={searchRef} compact />
      {breadcrumbs.length > 1 ? (
        <BreadcrumbTrail breadcrumbs={breadcrumbs} onCrumbClick={onCrumbClick} compact />
      ) : null}
    </div>
  );
}
