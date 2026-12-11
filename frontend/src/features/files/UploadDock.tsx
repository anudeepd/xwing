import { useEffect } from "react";
import * as m from "motion/react-m";
import { ActionIcon, Badge, Button, Group, Paper, Progress, Text, Tooltip } from "@mantine/core";
import { IconRefresh, IconX } from "@tabler/icons-react";
import { formatBytes, prefersReducedMotion } from "../../format";
import { uploadItemLabel, uploadSummary, uploadSummaryKind } from "../../upload-summary";
import { uploadManager } from "./upload-store";
import type { UploadSnapshot } from "./upload-store";

const EASE_OUT: [number, number, number, number] = [0.16, 1, 0.3, 1];

function presenceDuration(reduced: boolean, seconds = 0.18): number {
  return reduced ? 0 : seconds;
}

function progressColor(status: string): string {
  if (status === "completed") return "teal";
  if (status === "failed") return "red";
  if (status === "cancelled") return "gray";
  return "xwing";
}

function summaryColor(snapshot: UploadSnapshot): string {
  const kind = uploadSummaryKind(snapshot);
  if (kind === "active") return "xwing";
  if (kind === "error") return "red";
  if (kind === "complete") return "teal";
  return "gray";
}

/**
 * The uploads panel: one row per file with its progress, speed and the
 * retry/cancel affordance its state allows. Completed runs clear themselves
 * after a few idle seconds; the header's clear button does it on demand.
 */
export function UploadDock({ snapshot }: { snapshot: UploadSnapshot }): React.JSX.Element {
  const reduced = prefersReducedMotion();
  useEffect(() => {
    const hasCompleted = snapshot.items.some((item) => item.status === "completed");
    const hasActive = snapshot.items.some((item) =>
      ["queued", "preparing", "uploading", "retrying"].includes(item.status),
    );
    if (!hasCompleted || hasActive) return;

    // The exit belongs to the AnimatePresence around this dock, so the timer
    // only has to clear the successful items.
    const waitTimer = window.setTimeout(() => uploadManager.dismissSuccessful(), 4000);
    return () => window.clearTimeout(waitTimer);
  }, [snapshot.items]);

  const dismissible = snapshot.items.some(
    (item) => item.status === "completed" || item.status === "cancelled",
  );

  return (
    <m.div
      className="upload-dock"
      initial={reduced ? false : { opacity: 0, y: 10, scale: 0.97 }}
      animate={{ opacity: 1, y: 0, scale: 1 }}
      exit={reduced ? { opacity: 1 } : { opacity: 0, y: 9, scale: 0.98 }}
      transition={{ duration: presenceDuration(reduced), ease: EASE_OUT }}
    >
      <Paper component="aside" className="upload-dock" aria-label="Uploads" shadow="lg" withBorder>
        <Group justify="space-between" className="upload-header" p="xs" pl="sm">
          <Group gap="sm">
            <Text size="sm" fw={600}>
              Uploads
            </Text>
            <Badge
              className={`upload-summary${uploadSummaryKind(snapshot) === "muted" ? " text-xw-muted" : ""}`}
              color={summaryColor(snapshot)}
              variant="light"
              role="status"
            >
              {uploadSummary(snapshot)}
            </Badge>
          </Group>
          <Tooltip label="Clear finished uploads" events={{ hover: true, focus: true, touch: true }}>
            <ActionIcon
              variant="subtle"
              color="gray"
              size="sm"
              aria-label="Clear finished uploads"
              disabled={!dismissible}
              onClick={() => uploadManager.dismissCompleted()}
            >
              <IconX size={14} stroke={1.8} aria-hidden />
            </ActionIcon>
          </Tooltip>
        </Group>
        <div className="upload-items">
          {snapshot.items.map((item) => {
            const percent = item.size ? Math.round((item.uploaded / item.size) * 100) : 0;
            return (
              <m.div
                className={`upload-item ${item.status}`}
                key={item.id}
                layout
                initial={{ opacity: 0 }}
                animate={{ opacity: 1 }}
                role="group"
                aria-label={`${item.relativePath}, ${uploadItemLabel(item)}`}
              >
                <div className="upload-line">
                  <span title={item.relativePath}>{item.relativePath}</span>
                  <strong>{item.status === "completed" ? "Done" : `${percent}%`}</strong>
                </div>
                <Progress
                  className="progress-track"
                  data-status={item.status}
                  value={percent}
                  color={progressColor(item.status)}
                  size="xs"
                  my={8}
                  aria-label={`${item.relativePath} upload progress`}
                />
                <div className="upload-meta">
                  <span>
                    {uploadItemLabel(item)}
                    {item.status === "uploading" && item.speed > 0 ? ` · ${formatBytes(item.speed)}/s` : ""}
                  </span>
                  <span>
                    {item.status === "failed" || item.status === "cancelled" ? (
                      <Button
                        variant="subtle"
                        size="compact-xs"
                        leftSection={<IconRefresh size={12} stroke={1.8} aria-hidden />}
                        onClick={() => uploadManager.retry(item.id)}
                      >
                        Retry
                      </Button>
                    ) : item.status !== "completed" ? (
                      <Button variant="subtle" size="compact-xs" onClick={() => uploadManager.cancel(item.id)}>
                        Cancel
                      </Button>
                    ) : null}
                  </span>
                </div>
              </m.div>
            );
          })}
        </div>
      </Paper>
    </m.div>
  );
}

export default UploadDock;
