import { Box, Button, Group, Kbd, Modal, Stack, Text } from "@mantine/core";
import { useEffect, type ReactNode } from "react";
import { MotionPress } from "./motion";

export interface ConfirmModalProps {
  opened: boolean;
  onClose: () => void;
  onConfirm: () => void | Promise<void>;
  title: string;
  children?: ReactNode;
  confirmLabel?: string;
  cancelLabel?: string;
  danger?: boolean;
  loading?: boolean;
}

/**
 * Shared confirmation surface. Destructive confirmations are exposed as
 * `role="alertdialog"` on the Mantine Modal content (focus trap, Esc close and
 * focus restoration stay Mantine's). Focus lands on Cancel; the primary action
 * is violet filled unless `danger`, which uses the danger role.
 */
export function ConfirmModal({
  opened,
  onClose,
  onConfirm,
  title,
  children,
  confirmLabel = "Confirm",
  cancelLabel = "Cancel",
  danger = false,
  loading = false,
}: ConfirmModalProps): React.JSX.Element {
  useEffect(() => {
    if (!opened) return;
    const applyRole = (): void => {
      const dialog = document.querySelector<HTMLElement>(".mantine-Modal-content");
      if (dialog) dialog.setAttribute("role", danger ? "alertdialog" : "dialog");
    };
    applyRole();
    const observer = new MutationObserver(applyRole);
    observer.observe(document.body, { childList: true, subtree: true });
    const timer = window.setTimeout(applyRole, 50);
    return () => {
      observer.disconnect();
      window.clearTimeout(timer);
    };
  }, [opened, danger]);

  // Disabling the confirm button while a request runs drops focus to <body>
  // in Chromium. When the request settles, hand focus back to Cancel if it did
  // not land on another control inside the dialog.
  useEffect(() => {
    if (!opened || loading) return;
    const dialog = document.querySelector<HTMLElement>(".mantine-Modal-content");
    const active = document.activeElement;
    if (!dialog || (active instanceof HTMLElement && dialog.contains(active))) return;
    dialog.querySelector<HTMLElement>("[data-autofocus]")?.focus();
  }, [opened, loading]);

  return (
    <Modal
      opened={opened}
      onClose={onClose}
      title={
        <Group justify="space-between" align="center" gap="md" wrap="nowrap" w="100%">
          <Text fz={16} fw={700} lh={1.25}>
            {title}
          </Text>
          <Kbd size="xs">Esc</Kbd>
        </Group>
      }
      withinPortal
      withCloseButton={false}
      closeOnClickOutside={!loading}
      closeOnEscape={!loading}
      classNames={{ content: "xw-modal-surface" }}
    >
      <Stack gap="md">
        {children !== undefined && children !== null ? (
          typeof children === "string" || typeof children === "number" ? (
            <Text size="sm" c="var(--xw-text-sec)" style={{ textWrap: "pretty" }}>
              {children}
            </Text>
          ) : (
            <Box className="xw-confirm-content">{children}</Box>
          )
        ) : null}
        <Group justify="flex-end" gap="xs">
          <MotionPress>
            <Button
              variant="default"
              onClick={onClose}
              disabled={loading}
              data-autofocus
              styles={{
                root: {
                  background: "var(--xw-raised)",
                  borderColor: "var(--xw-border)",
                  color: "var(--xw-text)",
                },
              }}
            >
              {cancelLabel}
            </Button>
          </MotionPress>
          <MotionPress>
            <Button
              onClick={onConfirm}
              loading={loading}
              {...(danger
                ? {
                    styles: {
                      root: {
                        background: "var(--xw-danger-solid)",
                        borderColor: "var(--xw-danger-solid)",
                        color: "#ffffff",
                      },
                    },
                  }
                : {})}
            >
              {confirmLabel}
            </Button>
          </MotionPress>
        </Group>
      </Stack>
    </Modal>
  );
}
