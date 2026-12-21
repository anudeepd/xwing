import {
  ActionIcon,
  Button,
  Drawer,
  Group,
  Menu,
  SegmentedControl,
  Stack,
  Text,
  Tooltip,
} from "@mantine/core";
import { useMediaQuery } from "@mantine/hooks";
import {
  IconCancel,
  IconChevronDown,
  IconFolderUp,
  IconRefresh,
  IconUpload,
} from "@tabler/icons-react";
import { useRef } from "react";
import { AnimatedProgress } from "../../components/ui";
import { formatBytes } from "../../format";
import type { Parallelism } from "../../types";
import type { UploadItem, UploadSnapshot } from "../../upload-manager";
import { isWorking, uploadItemLabel } from "../../upload-summary";
import { drawerRightTransition } from "../../theme";

function itemPercent(item: UploadItem): number {
  return item.size > 0 ? Math.min(100, Math.round((item.uploaded / item.size) * 100)) : 0;
}

function aggregatePercent(items: readonly UploadItem[]): number {
  let total = 0;
  let sent = 0;
  for (const item of items) {
    total += item.size;
    sent += item.status === "completed" ? item.size : item.uploaded;
  }
  return total > 0 ? Math.round((sent / total) * 100) : 0;
}

export interface UploadControlProps {
  canWrite?: boolean | undefined;
  policyHint?: string | undefined;
  onUploadFiles?: (() => void) | undefined;
  onUploadFolder?: (() => void) | undefined;
  compact?: boolean | undefined;
  size?: number | undefined;
  fullWidth?: boolean | undefined;
}

/**
 * One Upload trigger for the browser top bar and the Transfers drawer:
 * primary click opens the file picker, the chevron menu adds folder upload
 * without rendering duplicate, conflicting upload buttons.
 */
export function UploadControl({
  canWrite = true,
  policyHint,
  onUploadFiles,
  onUploadFolder,
  compact = false,
  size = 36,
  fullWidth = false,
}: UploadControlProps): React.JSX.Element {
  const triggerRef = useRef<HTMLButtonElement>(null);
  const menuTriggerRef = useRef<HTMLButtonElement>(null);
  const coarse = useMediaQuery("(pointer: coarse)", false);
  const disabled = !canWrite;
  const primaryAction = onUploadFiles ?? onUploadFolder;

  if (compact) {
    return (
      <>
        <ActionIcon
          ref={triggerRef}
          variant="filled"
          color="violet"
          size={size}
          aria-label="Upload"
          disabled={disabled}
          aria-describedby={disabled ? policyHint : undefined}
          onClick={() => primaryAction?.()}
        >
          <IconUpload size={16} stroke={1.6} aria-hidden />
        </ActionIcon>
        <Tooltip
          label="Upload files"
          target={triggerRef}
          withArrow
          openDelay={400}
          closeDelay={100}
          disabled={coarse}
        />
      </>
    );
  }

  return (
    <Group gap={4} wrap="nowrap" w={fullWidth ? "100%" : undefined}>
      <Button
        ref={triggerRef}
        size="sm"
        h={size}
        leftSection={<IconUpload size={15} stroke={1.6} aria-hidden />}
        disabled={disabled}
        aria-describedby={disabled ? policyHint : undefined}
        onClick={() => primaryAction?.()}
        flex={fullWidth ? 1 : undefined}
      >
        Upload
      </Button>
      {onUploadFolder ? (
        <Menu position="bottom-end" width={196} withinPortal disabled={disabled}>
          <Menu.Target>
            <ActionIcon
              ref={menuTriggerRef}
              variant="default"
              size={size}
              className="xw-default-control"
              aria-label="More upload options"
              disabled={disabled}
              aria-describedby={disabled ? policyHint : undefined}
            >
              <IconChevronDown size={14} stroke={1.6} aria-hidden />
            </ActionIcon>
          </Menu.Target>
          <Menu.Dropdown>
            {onUploadFiles ? (
              <Menu.Item
                leftSection={<IconUpload size={14} stroke={1.6} aria-hidden />}
                onClick={onUploadFiles}
              >
                Upload files
              </Menu.Item>
            ) : null}
            <Menu.Item
              leftSection={<IconFolderUp size={14} stroke={1.6} aria-hidden />}
              onClick={onUploadFolder}
            >
              Upload folder
            </Menu.Item>
          </Menu.Dropdown>
        </Menu>
      ) : null}
      <Tooltip
        label="Upload files"
        target={triggerRef}
        withArrow
        openDelay={400}
        closeDelay={100}
        disabled={coarse}
      />
      {onUploadFolder ? (
        <Tooltip
          label="More upload options"
          target={menuTriggerRef}
          withArrow
          openDelay={400}
          closeDelay={100}
          disabled={coarse}
        />
      ) : null}
    </Group>
  );
}

function focusItem(items: readonly UploadItem[]): UploadItem {
  return (
    items.find((item) => item.status === "uploading") ??
    items.find(isWorking) ??
    items.find((item) => item.status === "failed") ??
    items[items.length - 1]!
  );
}

export interface UploadBarProps {
  snapshot: UploadSnapshot;
  variant?: "desktop" | "mobile";
  onRetry: (id: string) => void;
  onCancel: (id: string) => void;
}

/**
 * Resumable SHA-256 upload strip (DESIGN.md §8.1). Desktop: 50px panel card
 * at the end of the listing; mobile: safe-area bottom bar. Only active while
 * the upload store holds items; auto-dismiss removes it with the finished set.
 */
export function UploadBar({
  snapshot,
  variant = "desktop",
  onRetry,
  onCancel,
}: UploadBarProps): React.JSX.Element | null {
  if (!snapshot.items.length) return null;
  const item = focusItem(snapshot.items);
  const percent = aggregatePercent(snapshot.items);
  const itemPct = itemPercent(item);
  const working = isWorking(item);
  const failed = item.status === "failed";
  const completed = item.status === "completed";
  const label = uploadItemLabel(item);
  const verified = completed ? " · SHA-256 verified" : "";
  const meta =
    variant === "mobile"
      ? `${label}${verified}`
      : `${formatBytes(completed ? item.size : item.uploaded)} / ${formatBytes(item.size)} (${itemPct}%) · ${label}${verified}`;

  if (variant === "mobile") {
    return (
      <div
        className="xw-mobile-upload-bar"
        role="region"
        aria-label="Upload progress"
        aria-live="polite"
      >
        <Group justify="space-between" wrap="nowrap" gap="sm" mb={4}>
          <Text fz={12} ff="monospace" fw={600} c="var(--xw-text)" truncate>
            {meta}
          </Text>
          <Group gap={4} wrap="nowrap">
            <Text
              fz={12}
              ff="monospace"
              c="var(--xw-text-muted)"
              style={{ fontVariantNumeric: "tabular-nums" }}
            >
              {formatBytes(item.uploaded)} / {formatBytes(item.size)}
            </Text>
            {failed ? (
              <Tooltip label="Retry chunk" withArrow>
                <ActionIcon
                  variant="subtle"
                  color="gray"
                  size={30}
                  aria-label="Retry chunk"
                  onClick={() => onRetry(item.id)}
                >
                  <IconRefresh size={14} aria-hidden />
                </ActionIcon>
              </Tooltip>
            ) : working ? (
              <Tooltip label="Cancel upload" withArrow>
                <ActionIcon
                  variant="subtle"
                  color="gray"
                  size={30}
                  aria-label="Cancel upload"
                  onClick={() => onCancel(item.id)}
                >
                  <IconCancel size={14} aria-hidden />
                </ActionIcon>
              </Tooltip>
            ) : null}
          </Group>
        </Group>
        <AnimatedProgress value={percent} label={`Upload ${percent}% complete`} height={4} />
      </div>
    );
  }

  return (
    <div className="xw-upload-bar" role="region" aria-label="Upload progress" aria-live="polite">
      <Group justify="space-between" wrap="nowrap" gap="sm">
        <Text fz={12} ff="monospace" fw={500} c="var(--xw-text)" truncate title={item.relativePath}>
          {item.relativePath}
        </Text>
        <Group gap={6} wrap="nowrap">
          <Text
            fz={11}
            ff="monospace"
            c="var(--xw-text-muted)"
            style={{ fontVariantNumeric: "tabular-nums", whiteSpace: "nowrap" }}
          >
            {meta}
          </Text>
          {failed ? (
            <Tooltip label="Retry chunk" withArrow openDelay={400} closeDelay={100}>
              <ActionIcon
                variant="subtle"
                color="gray"
                size={28}
                aria-label={`Retry ${item.relativePath}`}
                onClick={() => onRetry(item.id)}
              >
                <IconRefresh size={14} aria-hidden />
              </ActionIcon>
            </Tooltip>
          ) : working ? (
            <Tooltip label="Cancel upload" withArrow openDelay={400} closeDelay={100}>
              <ActionIcon
                variant="subtle"
                color="gray"
                size={28}
                aria-label={`Cancel ${item.relativePath}`}
                onClick={() => onCancel(item.id)}
              >
                <IconCancel size={14} aria-hidden />
              </ActionIcon>
            </Tooltip>
          ) : null}
        </Group>
      </Group>
      <div style={{ marginTop: 8 }}>
        <AnimatedProgress value={percent} label={`Upload ${percent}% complete`} height={4} />
      </div>
    </div>
  );
}

function UploadRow({
  item,
  onRetry,
  onCancel,
}: {
  item: UploadItem;
  onRetry: (id: string) => void;
  onCancel: (id: string) => void;
}): React.JSX.Element {
  const percent = itemPercent(item);
  const working = isWorking(item);
  return (
    <Stack gap={6}>
      <Group justify="space-between" wrap="nowrap" gap="xs">
        <Text fz={12} ff="monospace" truncate title={item.relativePath}>
          {item.relativePath}
        </Text>
        <Group gap={4} wrap="nowrap">
          <Text
            fz={11}
            ff="monospace"
            c="var(--xw-text-muted)"
            style={{ fontVariantNumeric: "tabular-nums" }}
          >
            {item.status === "completed" ? "Done" : `${percent}%`}
          </Text>
          {item.status === "failed" || item.status === "cancelled" ? (
            <Tooltip label="Retry chunk" withArrow>
              <ActionIcon
                variant="subtle"
                color="gray"
                size={30}
                aria-label={`Retry ${item.relativePath}`}
                onClick={() => onRetry(item.id)}
              >
                <IconRefresh size={14} aria-hidden />
              </ActionIcon>
            </Tooltip>
          ) : null}
          {working ? (
            <Tooltip label="Cancel upload" withArrow>
              <ActionIcon
                variant="subtle"
                color="gray"
                size={30}
                aria-label={`Cancel ${item.relativePath}`}
                onClick={() => onCancel(item.id)}
              >
                <IconCancel size={14} aria-hidden />
              </ActionIcon>
            </Tooltip>
          ) : null}
        </Group>
      </Group>
      <AnimatedProgress value={percent} label={`${item.relativePath}: ${percent}%`} height={5} />
      <Text fz={11} c={item.status === "failed" ? "var(--xw-danger-text)" : "var(--xw-text-muted)"}>
        {item.status === "completed"
          ? `${formatBytes(item.size)} · SHA-256 verified`
          : uploadItemLabel(item)}
      </Text>
    </Stack>
  );
}

const PARALLEL_VALUES: Parallelism[] = [1, 2, 4, 8];

export interface UploadsDrawerProps {
  opened: boolean;
  onClose: () => void;
  snapshot: UploadSnapshot;
  onRetry: (id: string) => void;
  onCancel: (id: string) => void;
  onClearFinished: () => void;
  canWrite?: boolean;
  onUploadFiles?: () => void;
  onUploadFolder?: () => void;
  onParallelChange?: (value: Parallelism) => void;
}

export function UploadsDrawer({
  opened,
  onClose,
  snapshot,
  onRetry,
  onCancel,
  onClearFinished,
  canWrite = true,
  onUploadFiles,
  onUploadFolder,
  onParallelChange,
}: UploadsDrawerProps): React.JSX.Element {
  const dismissible = snapshot.items.some(
    (item) => item.status === "completed" || item.status === "cancelled",
  );
  return (
    <Drawer.Root
      opened={opened}
      onClose={onClose}
      position="right"
      size={320}
      padding="md"
      lockScroll={false}
      transitionProps={{
        duration: 160,
        exitDuration: 120,
        timingFunction: "ease-out",
        transition: drawerRightTransition,
      }}
      classNames={{ content: "xw-panel-drawer" }}
    >
      <Drawer.Overlay backgroundOpacity={0.4} />
      <Drawer.Content>
        <Drawer.Header>
          <Drawer.Title fz={16} fw={700} lh={1.25}>
            Transfers
          </Drawer.Title>
          <Group gap="xs">
            {dismissible ? (
              <Button size="compact-xs" variant="subtle" color="gray" onClick={onClearFinished}>
                Clear finished
              </Button>
            ) : null}
            <Drawer.CloseButton aria-label="Close transfers" />
          </Group>
        </Drawer.Header>
        <Drawer.Body>
          <Stack gap="md">
            {onUploadFiles || onUploadFolder ? (
              <UploadControl
                canWrite={canWrite}
                onUploadFiles={onUploadFiles}
                onUploadFolder={onUploadFolder}
                fullWidth
              />
            ) : null}
            {onParallelChange ? (
              <div>
                <Text
                  fz={11}
                  fw={700}
                  tt="uppercase"
                  c="var(--xw-text-muted)"
                  mb={6}
                  style={{ letterSpacing: "var(--xw-tracking-eyebrow)" }}
                >
                  Parallel uploads
                </Text>
                <SegmentedControl
                  fullWidth
                  size="xs"
                  value={String(snapshot.parallel)}
                  onChange={(value) => {
                    const parsed = Number(value);
                    if (PARALLEL_VALUES.includes(parsed as Parallelism)) {
                      onParallelChange(parsed as Parallelism);
                    }
                  }}
                  data={PARALLEL_VALUES.map((value) => ({
                    label: String(value),
                    value: String(value),
                  }))}
                  aria-label="Parallel uploads"
                />
              </div>
            ) : null}

            {snapshot.items.length === 0 ? (
              <Text fz={13} c="var(--xw-text-muted)" py="md">
                No transfers
              </Text>
            ) : (
              <Stack gap="md">
                {snapshot.items.map((item) => (
                  <UploadRow key={item.id} item={item} onRetry={onRetry} onCancel={onCancel} />
                ))}
              </Stack>
            )}
          </Stack>
        </Drawer.Body>
      </Drawer.Content>
    </Drawer.Root>
  );
}
