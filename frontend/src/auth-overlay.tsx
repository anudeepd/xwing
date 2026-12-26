import { Button, Loader, Overlay, Paper, Stack, Text, Title } from "@mantine/core";
import { IconLock } from "@tabler/icons-react";
import { m } from "motion/react";
import { AUTH_OVERLAY_COPY, redirectToLoginNow } from "./shared.js";

/**
 * Session overlay shared by the file browser and editor. The admin template
 * carries the same copy in DOM form so it can paint before the bundle loads.
 */
export function AuthOverlay({ kind }: { kind: keyof typeof AUTH_OVERLAY_COPY }): React.JSX.Element {
  const copy = AUTH_OVERLAY_COPY[kind];
  return (
    <div className="auth-overlay" role="status" aria-live="polite">
      <Overlay fixed center backgroundOpacity={0.7} zIndex={600} p="md">
        <m.div
          initial={{ opacity: 0, y: 4, scale: 0.99 }}
          animate={{ opacity: 1, y: 0, scale: 1 }}
          transition={{ duration: 0.16, ease: "easeOut" }}
          style={{ width: "min(100%, 384px)" }}
        >
          <Paper
            radius="xl"
            p="lg"
            w="100%"
            className="xw-modal-surface"
            styles={{ root: { boxShadow: "var(--xw-shadow-float)" } }}
          >
            <Stack gap="md">
              <Stack gap={4}>
                <span className="xw-auth-icon" aria-hidden="true">
                  {copy.action ? (
                    <IconLock size={17} stroke={1.6} />
                  ) : (
                    <Loader size="xs" color="var(--xw-accent)" />
                  )}
                </span>
                <Title order={2} fz={16} fw={700} lh={1.25}>
                  {copy.title}
                </Title>
                <Text fz={13} c="var(--xw-text-muted)">
                  {copy.message}
                </Text>
              </Stack>
              {copy.action ? (
                <Button fullWidth h={38} onClick={() => redirectToLoginNow()}>
                  {copy.action}
                </Button>
              ) : null}
            </Stack>
          </Paper>
        </m.div>
      </Overlay>
    </div>
  );
}
