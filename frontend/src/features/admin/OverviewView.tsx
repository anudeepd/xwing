import { Group, Paper, Skeleton, Stack, Text, ThemeIcon } from "@mantine/core";
import {
  IconActivity,
  IconDatabase,
  IconTrash,
  IconUserCheck,
  IconUsers,
} from "@tabler/icons-react";
import type { Icon } from "@tabler/icons-react";
import { formatBytes } from "../../format";
import type { Metrics } from "./api";

/** The console's loading shape: a card heading, the toolbar, then rows. Static,
 *  so nothing moves while it waits; it wears the card the payload will arrive
 *  in so the real heading lands where the skeleton's title was. */
export function LoadingCard(): React.JSX.Element {
  return (
    <Paper className="loading-card" withBorder p="lg" role="status">
      <span className="sr-only">Loading admin data…</span>
      <Stack gap="sm">
        <Skeleton height={20} width="30%" />
        <Group gap="sm" grow>
          <Skeleton height={36} />
          <Skeleton height={36} />
          <Skeleton height={36} />
        </Group>
        <Stack gap="xs">
          {Array.from({ length: 6 }, (_, index) => (
            <Skeleton key={index} height={14} />
          ))}
        </Stack>
      </Stack>
    </Paper>
  );
}

interface MetricCardData {
  label: string;
  value: string;
  hint: string;
  Icon: Icon;
  color: string;
}

export function OverviewView({ metrics }: { metrics: Metrics }): React.JSX.Element {
  const cards: MetricCardData[] = [
    {
      label: "Configured users",
      value: String(metrics.configured_users),
      hint: "Explicit entries in users.yaml",
      Icon: IconUsers,
      color: "xwing",
    },
    {
      label: "Active users",
      value: String(metrics.active_users),
      hint: `Seen in audit log, last ${metrics.active_window_minutes} minutes`,
      Icon: IconUserCheck,
      color: "teal",
    },
    {
      label: "Activity",
      value: String(metrics.activity_events),
      hint: `Recorded events, last ${metrics.active_window_minutes} minutes`,
      Icon: IconActivity,
      color: "blue",
    },
    {
      label: "Stored files",
      value: String(metrics.storage.files),
      hint: formatBytes(metrics.storage.bytes),
      Icon: IconDatabase,
      color: "orange",
    },
    {
      label: "Recoverable trash",
      value: String(metrics.trash.items),
      hint: formatBytes(metrics.trash.bytes),
      Icon: IconTrash,
      color: "red",
    },
  ];

  // A plain CSS grid, not Mantine's SimpleGrid: its responsive cols inject
  // a runtime <style> tag, which the strict CSP refuses (see admin.css).
  return (
    <div className="metric-grid">
      {cards.map(({ label, value, hint, Icon: MetricIcon, color }) => (
        <Paper key={label} className="metric-card" withBorder p="md" radius="md">
          <Stack gap="xs" h="100%">
            <Group justify="space-between" align="flex-start" wrap="nowrap">
              <Text size="xs" c="dimmed">
                {label}
              </Text>
              <ThemeIcon variant="light" color={color} size="md" radius="md" aria-hidden>
                <MetricIcon size={16} stroke={1.8} aria-hidden />
              </ThemeIcon>
            </Group>
            <Text className="metric-value" size="xl" fw={700} mt="auto">
              {value}
            </Text>
            <Text size="xs" c="dimmed">
              {hint}
            </Text>
          </Stack>
        </Paper>
      ))}
    </div>
  );
}

export default OverviewView;
