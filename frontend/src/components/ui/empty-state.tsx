import { Box, Stack, Text, Title } from "@mantine/core";
import type { ReactNode } from "react";

export interface EmptyStateProps {
  title: string;
  description?: string;
  action?: ReactNode;
  icon?: ReactNode;
}

/**
 * One clear next step. Quiet icon disc above the headline, at most one short
 * explanation, and the view's single primary action when the user can act.
 */
export function EmptyState({
  title,
  description,
  action,
  icon,
}: EmptyStateProps): React.JSX.Element {
  return (
    <Stack
      className="xw-empty-state"
      align="center"
      justify="center"
      gap="xs"
      py={{ base: 24, sm: 48 }}
      px={{ base: "md", sm: "xl" }}
    >
      {icon ? (
        <Box className="xw-empty-icon" aria-hidden="true">
          {icon}
        </Box>
      ) : null}
      <Title order={2} fz={{ base: 14, sm: 15 }} fw={600} ta="center" lh={1.35}>
        {title}
      </Title>
      {description ? (
        <Text
          fz={{ base: 12.5, sm: 13 }}
          c="var(--xw-text-muted)"
          ta="center"
          maw={360}
          style={{ textWrap: "pretty" }}
        >
          {description}
        </Text>
      ) : null}
      {action ? <Box mt={4}>{action}</Box> : null}
    </Stack>
  );
}
