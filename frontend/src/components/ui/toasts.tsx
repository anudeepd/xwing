import { ActionIcon, Box, Group, Paper, Text } from "@mantine/core";
import { notifications, useNotifications } from "@mantine/notifications";
import { IconCheck, IconInfoCircle, IconX } from "@tabler/icons-react";
import { AnimatePresence, m } from "motion/react";
import { isValidElement, useCallback, useEffect, useRef, useState } from "react";

interface TimedNotification {
  id: string;
  autoClose?: boolean | number;
  withCloseButton?: boolean;
  color?: string;
  title?: React.ReactNode;
  message?: React.ReactNode;
  onClose?: (notification: unknown) => void;
}

const SUCCESS_DURATION_MS = 4000;
const ERROR_DURATION_MS = 6000;
const ACTION_DURATION_MS = 10000;
const LEGACY_DEFAULT_MS = 5200;
const LEGACY_LONG_MS = 15000;
const ACTION_COPY = /\b(undo|deleted?|restored?)\b/i;

function notificationText(node: React.ReactNode): string {
  if (node === null || node === undefined || typeof node === "boolean") return "";
  if (typeof node === "string" || typeof node === "number") return String(node);
  if (Array.isArray(node)) return node.map(notificationText).join(" ");
  if (isValidElement<{ children?: React.ReactNode }>(node)) {
    const children = node.props.children;
    return children === undefined ? "" : notificationText(children);
  }
  return "";
}

/**
 * Per-tone lifetime. The shared browser/admin toast helpers pass the legacy
 * 5200/15000ms defaults; those resolve to the DESIGN.md §6 per-tone values,
 * while a genuinely custom caller duration (e.g. editor save 2500ms) is kept.
 */
function resolveToastDuration(item: TimedNotification, isError: boolean): number | null {
  if (item.autoClose === false) return null;
  const fullText = `${notificationText(item.title)} ${notificationText(item.message)}`;
  const fallback = isError
    ? ERROR_DURATION_MS
    : ACTION_COPY.test(fullText)
      ? ACTION_DURATION_MS
      : SUCCESS_DURATION_MS;
  const requested = item.autoClose;
  if (typeof requested !== "number" || !Number.isFinite(requested) || requested <= 0) {
    return fallback;
  }
  if (requested === LEGACY_DEFAULT_MS || requested === LEGACY_LONG_MS) return fallback;
  return requested;
}

function ToastItem({
  item,
  onDismiss,
}: {
  item: TimedNotification;
  onDismiss: (id: string) => void;
}): React.JSX.Element {
  const isError = item.color === "red";
  const tone = isError ? "danger" : item.color === "violet" ? "accent" : "success";
  const duration = resolveToastDuration(item, isError);
  const [hovered, setHovered] = useState(false);
  const [focused, setFocused] = useState(false);
  const paused = hovered || focused;
  const remaining = useRef(duration ?? 0);
  const startedAt = useRef(0);
  const timer = useRef<number | null>(null);

  useEffect(() => {
    if (paused || duration === null) return;
    startedAt.current = Date.now();
    timer.current = window.setTimeout(() => {
      timer.current = null;
      remaining.current = 0;
      onDismiss(item.id);
    }, remaining.current);
    return () => {
      if (timer.current === null) return;
      window.clearTimeout(timer.current);
      timer.current = null;
      remaining.current = Math.max(0, remaining.current - (Date.now() - startedAt.current));
    };
  }, [duration, item.id, onDismiss, paused]);

  return (
    <m.div
      className={`xw-toast xw-toast--${tone}`}
      role={isError ? "alert" : "status"}
      initial={{ opacity: 0, y: 6 }}
      animate={{ opacity: 1, y: 0 }}
      exit={{ opacity: 0, y: 4, transition: { duration: 0.14, ease: "easeOut" } }}
      transition={{ duration: 0.18, ease: "easeOut" }}
      onMouseEnter={() => setHovered(true)}
      onMouseLeave={() => setHovered(false)}
      onMouseOver={(event) => {
        if (
          !(event.relatedTarget instanceof Node) ||
          !event.currentTarget.contains(event.relatedTarget)
        ) {
          setHovered(true);
        }
      }}
      onMouseOut={(event) => {
        if (
          !(event.relatedTarget instanceof Node) ||
          !event.currentTarget.contains(event.relatedTarget)
        ) {
          setHovered(false);
        }
      }}
      onFocus={(event) => {
        const next = event.relatedTarget instanceof Node ? event.relatedTarget : null;
        if (!event.currentTarget.contains(next)) setFocused(true);
      }}
      onBlur={(event) => {
        const next = event.relatedTarget instanceof Node ? event.relatedTarget : null;
        if (!event.currentTarget.contains(next)) setFocused(false);
      }}
    >
      <Paper radius={10} p="sm" className="xw-toast-card">
        <Group gap="xs" wrap="nowrap" align="flex-start">
          <span className="xw-toast-icon" aria-hidden="true">
            {isError ? (
              <IconInfoCircle size={16} stroke={1.6} aria-hidden />
            ) : (
              <IconCheck size={16} stroke={1.6} aria-hidden />
            )}
          </span>
          <Box miw={0} flex={1}>
            {item.title ? (
              <Text size="sm" fw={600} lh={1.25}>
                {item.title}
              </Text>
            ) : null}
            {item.message ? (
              <Text size="sm" lh={1.4} {...(item.title ? { c: "dimmed" as const } : {})}>
                {item.message}
              </Text>
            ) : null}
          </Box>
          {item.withCloseButton !== false ? (
            <ActionIcon
              variant="subtle"
              color="gray"
              size="sm"
              aria-label="Dismiss"
              onClick={() => notifications.hide(item.id)}
            >
              <IconX size={14} aria-hidden />
            </ActionIcon>
          ) : null}
        </Group>
        {duration !== null ? (
          <span
            className="xw-toast-timer toast-timer"
            aria-hidden="true"
            style={{
              animationDuration: `${duration}ms`,
              animationPlayState: paused ? "paused" : "running",
            }}
          />
        ) : null}
      </Paper>
    </m.div>
  );
}

/**
 * Notifications are stored by @mantine/notifications; this host renders them
 * with the DESIGN.md §6 toast preset (opacity/y, compositor-only, 180ms enter
 * / 140ms exit) instead of Mantine's max-height layout transition. Bottom-right
 * on desktop, bottom-center above the safe area on mobile.
 */
export function ToastHost(): React.ReactNode {
  const state = useNotifications();
  const items = state.notifications as unknown as TimedNotification[];
  const dismiss = useCallback((id: string) => {
    notifications.hide(id);
  }, []);

  useEffect(
    () => () => {
      notifications.clean();
    },
    [],
  );

  return (
    <Box className="xw-toast-host notify-rail" aria-live="polite" aria-atomic="false">
      <AnimatePresence initial={false}>
        {items.map((item) => (
          <ToastItem key={item.id} item={item} onDismiss={dismiss} />
        ))}
      </AnimatePresence>
    </Box>
  );
}
