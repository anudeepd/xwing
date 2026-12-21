import { Group, Text, Title } from "@mantine/core";
import type { ReactNode } from "react";

export interface PageHeaderProps {
  title: ReactNode;
  actions?: ReactNode;
  meta?: ReactNode;
}

/** Page title row: 20px/1.25 bold title, muted metadata, right-aligned actions. */
export function PageHeader({ title, actions, meta }: PageHeaderProps): React.JSX.Element {
  return (
    <Group justify="space-between" align="center" wrap="nowrap" gap="md">
      <Group gap="sm" align="center" wrap="nowrap" miw={0}>
        <Title order={2} fz={20} fw={700} lh={1.25}>
          {title}
        </Title>
        {meta ? (
          <Text
            fz={12}
            ff="monospace"
            c="var(--xw-text-muted)"
            style={{ fontVariantNumeric: "tabular-nums" }}
          >
            {meta}
          </Text>
        ) : null}
      </Group>
      {actions ? (
        <Group gap="xs" align="center" wrap="nowrap" ml="auto">
          {actions}
        </Group>
      ) : null}
    </Group>
  );
}
