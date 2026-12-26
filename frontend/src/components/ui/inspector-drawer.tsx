import { Box, Drawer, Text } from "@mantine/core";
import { useMediaQuery } from "@mantine/hooks";
import type { ReactNode } from "react";
import { drawerRightTransition, sheetBottomTransition } from "../../theme";

export interface InspectorDrawerProps {
  opened: boolean;
  onClose: () => void;
  title: string;
  subtitle?: string;
  children: ReactNode;
  width?: number;
}

/**
 * Right-anchored inspector drawer for tablet and mobile. Matches DESIGN.md §6:
 * right drawer on tablet (opacity + x 12px), bottom sheet on mobile (opacity +
 * y 16px), both compositor-only and <=180ms.
 */
export function InspectorDrawer({
  opened,
  onClose,
  title,
  subtitle,
  children,
  width = 300,
}: InspectorDrawerProps): React.JSX.Element {
  const mobile = useMediaQuery("(max-width: 39.99em)", false);
  return (
    <Drawer.Root
      opened={opened}
      onClose={onClose}
      position={mobile ? "bottom" : "right"}
      size={mobile ? "auto" : width}
      zIndex={350}
      lockScroll={false}
      padding="lg"
      transitionProps={
        mobile
          ? {
              duration: 180,
              exitDuration: 140,
              timingFunction: "ease-out",
              transition: sheetBottomTransition,
            }
          : {
              duration: 160,
              exitDuration: 120,
              timingFunction: "ease-out",
              transition: drawerRightTransition,
            }
      }
      classNames={{ content: "xw-inspector-drawer" }}
    >
      <Drawer.Overlay backgroundOpacity={0.45} />
      <Drawer.Content>
        <Drawer.Header>
          <Box miw={0}>
            <Drawer.Title fz={16} fw={700} lh={1.25}>
              {title}
            </Drawer.Title>
            {subtitle ? (
              <Text fz={12} c="var(--xw-text-muted)" ff="monospace" truncate mt={2}>
                {subtitle}
              </Text>
            ) : null}
          </Box>
          <Drawer.CloseButton aria-label="Close details" />
        </Drawer.Header>
        <Drawer.Body>{children}</Drawer.Body>
      </Drawer.Content>
    </Drawer.Root>
  );
}
