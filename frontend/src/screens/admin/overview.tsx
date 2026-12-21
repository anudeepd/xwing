import {
  Box,
  Group,
  NumberFormatter,
  Paper,
  SimpleGrid,
  Skeleton,
  Stack,
  Text,
} from "@mantine/core";
import * as m from "motion/react-m";
import { formatBytes } from "../../format";
import { AnimatedProgress } from "../../components/ui";
import { formatUptime, TABULAR_FIGURES } from "./shared";
import type { Metrics } from "./types";

function KpiCard({
  label,
  value,
  caption,
  numeric = true,
}: {
  label: string;
  value: number | string;
  caption: string;
  numeric?: boolean;
}): React.JSX.Element {
  return (
    <Paper className="xw-kpi-card metric-card" radius={12} p={{ base: 14, sm: 18 }}>
      <Stack gap={4}>
        <Text className="xw-kpi-label">{label}</Text>
        <Text className="xw-kpi-value" style={numeric ? TABULAR_FIGURES : undefined}>
          {typeof value === "number" ? (
            <NumberFormatter value={value} thousandSeparator="," />
          ) : (
            value
          )}
        </Text>
        <Text className="xw-kpi-caption">{caption}</Text>
      </Stack>
    </Paper>
  );
}

function HealthCard({ metrics }: { metrics: Metrics }): React.JSX.Element {
  const system = metrics.system;
  const hasSystem = Boolean(system);
  const healthy = system?.healthy ?? false;
  const version = system?.version ?? "";
  const uptime = formatUptime(system?.uptime_seconds ?? 0);
  const rss = system?.memory_rss_bytes ?? 0;
  const budget = system?.memory_budget_bytes ?? 512 * 1024 * 1024;
  const memoryPct = hasSystem && budget > 0 ? Math.min(100, (rss / budget) * 100) : 0;
  const connections = system?.active_connections ?? 0;
  const maxConnections = system?.max_connections ?? 256;
  const pillTone = !hasSystem ? "neutral" : healthy ? "success" : "danger";
  const pillText = hasSystem
    ? `● ${healthy ? "Healthy" : "Degraded"} · v${version} · Up ${uptime}`
    : "Health status unavailable";
  return (
    <Paper className="xw-console-card" radius={12} p={{ base: 14, sm: 18 }}>
      <Stack gap={8}>
        <Group justify="space-between" align="center" gap="xs" wrap="wrap">
          <Text
            component="h2"
            m={0}
            fz={{ base: 14, sm: 15 }}
            fw={600}
            lh={1.35}
            c="var(--xw-text)"
          >
            System Health
          </Text>
          <span className={`xw-pill xw-pill--${pillTone}`}>{pillText}</span>
        </Group>
        <AnimatedProgress
          value={memoryPct}
          label={
            hasSystem
              ? `Memory RSS: ${formatBytes(rss)} of ${formatBytes(budget)} (${Math.round(memoryPct)}%)`
              : "Memory RSS: not reported"
          }
          height={8}
          tone={memoryPct > 90 ? "danger" : "accent"}
        />
        <Group justify="space-between" gap="sm" wrap="wrap">
          <Text className="xw-mono-meta">
            {hasSystem
              ? `Memory: ${formatBytes(rss)} / ${formatBytes(budget)} (${Math.round(memoryPct)}%)`
              : "Memory: not reported"}
          </Text>
          <Text className="xw-mono-meta">
            {hasSystem
              ? `Connections: ${connections} / ${maxConnections} (HTTP + WebDAV)`
              : "Connections: not reported"}
          </Text>
        </Group>
      </Stack>
    </Paper>
  );
}

function VolumeCard({ metrics }: { metrics: Metrics }): React.JSX.Element {
  const volume = metrics.volume;
  const total = volume?.total_bytes ?? 0;
  const available = volume?.available_bytes ?? 0;
  const active = metrics.storage.bytes;
  const trash = metrics.trash.bytes;
  const denominator = total > 0 ? total : active + trash;
  const other = total > 0 ? Math.max(0, total - available - active - trash) : 0;
  const pct = (bytes: number): number =>
    denominator > 0 ? Math.min(100, (bytes / denominator) * 100) : 0;
  const segments = [
    { key: "active", value: active, color: "var(--xw-accent)", label: "Active" },
    { key: "trash", value: trash, color: "var(--xw-warning-solid)", label: "Trash" },
    { key: "used", value: other, color: "var(--xw-border)", label: "Other used" },
    { key: "free", value: available, color: "var(--xw-divider)", label: "Free" },
  ].filter((segment) => segment.value > 0 && pct(segment.value) > 0);
  const summary = `Active ${formatBytes(active)}, trash ${formatBytes(trash)}, free ${formatBytes(available)}`;
  return (
    <Paper className="xw-console-card" radius={12} p={{ base: 14, sm: 18 }}>
      <Stack gap={8}>
        <Group justify="space-between" align="center" gap="xs" wrap="wrap">
          <Text
            component="h2"
            m={0}
            fz={{ base: 14, sm: 15 }}
            fw={600}
            lh={1.35}
            c="var(--xw-text)"
          >
            Volume Allocation{total > 0 ? ` (${formatBytes(total)})` : ""}
          </Text>
          <Text className="xw-mono-meta">
            {formatBytes(active)} Active · {formatBytes(trash)} Trash
          </Text>
        </Group>
        <Box
          role="img"
          aria-label={summary}
          className="xw-volume-bar"
          h={8}
          style={{
            display: "flex",
            overflow: "hidden",
            borderRadius: 999,
            background: "var(--xw-divider)",
          }}
        >
          {segments.map((segment) => (
            <m.div
              key={segment.key}
              title={segment.label}
              style={{
                width: `${pct(segment.value)}%`,
                height: "100%",
                background: segment.color,
                transformOrigin: "left center",
              }}
              initial={{ scaleX: 0 }}
              animate={{ scaleX: 1 }}
              transition={{ duration: 0.16, ease: "easeOut" }}
            />
          ))}
        </Box>
        <Text className="xw-mono-meta" style={{ overflowWrap: "anywhere" }}>
          {total > 0
            ? `${formatBytes(available)} available on ${volume?.root ?? "/"}`
            : `${formatBytes(active + trash)} in X-wing storage`}
        </Text>
      </Stack>
    </Paper>
  );
}

function OverviewSkeleton(): React.JSX.Element {
  return (
    <Stack gap="lg" aria-busy="true">
      <SimpleGrid cols={{ base: 2, md: 4 }} spacing={{ base: "xs", sm: "md" }}>
        {[0, 1, 2, 3].map((index) => (
          <Skeleton key={index} height={109} radius={12} />
        ))}
      </SimpleGrid>
      <SimpleGrid cols={{ base: 1, md: 2 }} spacing={{ base: "xs", sm: "md" }}>
        <Skeleton height={104} radius={12} />
        <Skeleton height={104} radius={12} />
      </SimpleGrid>
    </Stack>
  );
}

export function OverviewView({ metrics }: { metrics: Metrics | undefined }): React.JSX.Element {
  if (!metrics) return <OverviewSkeleton />;
  return (
    <Stack gap="sm">
      <SimpleGrid cols={{ base: 2, md: 4 }} spacing={{ base: 10, sm: "md" }}>
        <KpiCard
          label="Configured users"
          value={metrics.configured_users}
          caption="Explicit entries in users.yaml"
        />
        <KpiCard
          label="Active users"
          value={metrics.active_users}
          caption={`Last ${metrics.active_window_minutes} minutes`}
        />
        <KpiCard
          label="Audit events"
          value={metrics.activity_events}
          caption={`Last ${metrics.active_window_minutes} minutes`}
        />
        <KpiCard
          label="Recoverable trash"
          value={metrics.trash.items}
          caption={`${formatBytes(metrics.trash.bytes)} pending`}
        />
      </SimpleGrid>
      <SimpleGrid cols={{ base: 1, md: 2 }} spacing={{ base: 10, sm: "md" }}>
        <HealthCard metrics={metrics} />
        <VolumeCard metrics={metrics} />
      </SimpleGrid>
    </Stack>
  );
}
