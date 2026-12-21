import type React from "react";
import { Box, Button, Group, Stack, Text } from "@mantine/core";
import { notifications } from "@mantine/notifications";
import { IconAlertTriangle, IconCheck } from "@tabler/icons-react";
import type { PermissionDetails, FailureNotice } from "./api";

export type ToastKind = "success" | "error" | "deleted" | "restored";

function DetailRow({ label, value }: { label: string; value: string }): React.JSX.Element {
  return (
    <Group gap="xs" wrap="nowrap" align="baseline">
      <Text size="xs" c="dimmed" miw={92}>
        {label}
      </Text>
      <Text size="xs" ff="monospace">
        {value}
      </Text>
    </Group>
  );
}

export function ErrorDetails({
  details,
}: {
  details: PermissionDetails | undefined;
}): React.JSX.Element | null {
  if (!details) return null;
  const rows: Array<[string, string]> = [
    ["Operation", details.operation],
    ["Requirement", details.requirement],
    ["Why", details.reason],
    ["xwing process", `${details.process.user} · ${details.process.group}`],
  ];
  return (
    <Box component="details">
      <Text component="summary" size="xs" c="dimmed">
        Technical details
      </Text>
      <Stack gap={4} mt={6}>
        {rows.map(([label, value]) => (
          <Group key={label} gap="xs" wrap="nowrap" align="baseline">
            <Text size="xs" c="dimmed" miw={92}>
              {label}
            </Text>
            <Text size="xs" ff="monospace">
              {value}
            </Text>
          </Group>
        ))}
        {details.nodes.map((node) => (
          <Box key={`${node.role}-${node.path}`} mt={6}>
            <Text size="xs" fw={600}>
              {node.role} · <code>{node.path}</code>
            </Text>
            {node.exists ? (
              <Stack gap={2} mt={4}>
                <DetailRow label="Owner" value={node.owner} />
                <DetailRow label="Group" value={node.group} />
                <DetailRow label="Mode" value={`${node.mode} ${node.symbolic}`} />
                <DetailRow label="Requires" value={node.requires.join(" + ") || "none"} />
                <DetailRow
                  label="xwing access"
                  value={`read ${node.access.read ? "yes" : "no"} · write ${node.access.write ? "yes" : "no"} · execute ${node.access.execute ? "yes" : "no"}`}
                />
              </Stack>
            ) : (
              <Text size="xs" c="dimmed" mt={2}>
                Missing
              </Text>
            )}
          </Box>
        ))}
      </Stack>
    </Box>
  );
}

/** Success and failure notices, with an optional action and the server's
 *  permission detail kept behind a disclosure rather than in the headline. */
export function addToast(
  message: string,
  kind: ToastKind = "success",
  action?: { label: string; run: () => void },
  duration = 5200,
  technical?: PermissionDetails,
): void {
  let id = "";
  const body = (
    <Stack gap="xs">
      <Text size="sm">{message}</Text>
      {action ? (
        <Button
          size="compact-xs"
          variant="light"
          w="fit-content"
          onClick={() => {
            notifications.hide(id);
            action.run();
          }}
        >
          {action.label}
        </Button>
      ) : null}
      {technical ? <ErrorDetails details={technical} /> : null}
    </Stack>
  );
  id = notifications.show({
    message: body,
    color: kind === "error" ? "red" : "teal",
    autoClose: duration,
    withCloseButton: true,
    icon:
      kind === "error" ? (
        <IconAlertTriangle size={16} aria-hidden />
      ) : (
        <IconCheck size={16} aria-hidden />
      ),
  });
}

export function addFailureToast(failure: FailureNotice): void {
  addToast(
    failure.message,
    "error",
    undefined,
    failure.technical ? 15000 : 5200,
    failure.technical,
  );
}
