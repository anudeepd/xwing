import {
  ActionIcon,
  Box,
  Button,
  Group,
  Image,
  Loader,
  Stack,
  Text,
  ThemeIcon,
  Tooltip,
} from "@mantine/core";
import {
  IconCheck,
  IconCopy,
  IconDownload,
  IconExternalLink,
  IconFile,
  IconFolder,
  IconPencil,
  IconTrash,
  IconX,
} from "@tabler/icons-react";
import { useEffect, useState } from "react";
import { MotionPress } from "../../components/ui";
import { formatBytes, formatDate } from "../../format";
import type { XwingBootstrapV1, XwingFile } from "../../types";
import { encodePath } from "../../types";
import { authFetch } from "./api";
import { fileFormatLabel, isImageFile } from "./file-visual";

type Permissions = XwingBootstrapV1["permissions"];

function accessLabel(permissions: Permissions): string {
  const parts: string[] = [];
  if (permissions.read) parts.push("Read");
  if (permissions.write) parts.push("Write");
  if (permissions.delete) parts.push("Delete");
  return parts.length ? parts.join(" · ") : "No access";
}

/** Fetch a small preview snippet for editable text files. Range requests keep
 *  large files cheap; failures quietly fall back to the icon preview. */
function useSnippet(file: XwingFile): { lines: string[]; loading: boolean } {
  const [state, setState] = useState<{ lines: string[]; loading: boolean }>({
    lines: [],
    loading: file.kind === "file" && file.editable,
  });

  useEffect(() => {
    if (file.kind !== "file" || !file.editable) {
      setState({ lines: [], loading: false });
      return;
    }
    const controller = new AbortController();
    setState({ lines: [], loading: true });
    authFetch(file.path, {
      headers: { Range: "bytes=0-600" },
      signal: controller.signal,
    })
      .then((response) => (response.ok ? response.text() : ""))
      .then((text) => {
        if (controller.signal.aborted) return;
        const lines = text
          .split(/\r?\n/)
          .slice(0, 5)
          .map((line) => line.slice(0, 60));
        setState({ lines, loading: false });
      })
      .catch(() => {
        if (!controller.signal.aborted) setState({ lines: [], loading: false });
      });
    return () => controller.abort();
  }, [file.kind, file.editable, file.path]);

  return state;
}

function colorSnippetLine(line: string): React.ReactNode {
  const trimmed = line.trim();
  if (!trimmed) return " ";
  const colon = trimmed.indexOf(":");
  if (colon > 0) {
    const key = trimmed.slice(0, colon + 1);
    const value = trimmed.slice(colon + 1);
    const isTrue = /\btrue\b/i.test(value);
    return (
      <>
        <span style={{ color: "var(--xw-code-key)" }}>{key}</span>
        <span style={{ color: isTrue ? "var(--xw-code-string)" : "var(--xw-text-sec)" }}>
          {value}
        </span>
      </>
    );
  }
  if (trimmed.startsWith("#")) {
    return <span style={{ color: "var(--xw-code-comment)" }}>{line}</span>;
  }
  return <span style={{ color: "var(--xw-text-sec)" }}>{line}</span>;
}

function Preview({ file }: { file: XwingFile }): React.JSX.Element {
  const snippet = useSnippet(file);

  if (isImageFile(file)) {
    return (
      <Box className="xw-inspector-preview xw-inspector-preview--image">
        <Image
          src={encodePath(file.path)}
          alt={`Preview of ${file.name}`}
          fit="contain"
          h={190}
          w="100%"
          radius="sm"
          loading="lazy"
          decoding="async"
        />
      </Box>
    );
  }

  if (snippet.loading) {
    return (
      <Box className="xw-inspector-preview xw-inspector-preview--center">
        <Loader size="xs" color="var(--xw-accent)" aria-label="Loading preview" />
      </Box>
    );
  }

  if (snippet.lines.length > 0) {
    return (
      <Box
        className="xw-inspector-preview xw-inspector-preview--code"
        component="pre"
        aria-label={`Preview of ${file.name}`}
        style={{
          overflowX: "auto",
          whiteSpace: "pre-wrap",
          overflowWrap: "anywhere",
          wordBreak: "break-word",
          maxWidth: "100%",
        }}
      >
        {snippet.lines.map((line, index) => (
          <div key={index}>{colorSnippetLine(line)}</div>
        ))}
      </Box>
    );
  }

  return (
    <Box className="xw-inspector-preview xw-inspector-preview--center">
      <ThemeIcon size={44} radius={12} variant="light" color="gray" aria-hidden="true">
        {file.kind === "directory" ? (
          <IconFolder size={22} stroke={1.6} aria-hidden />
        ) : (
          <IconFile size={22} stroke={1.6} aria-hidden />
        )}
      </ThemeIcon>
    </Box>
  );
}

function Details({
  file,
  permissions,
}: {
  file: XwingFile;
  permissions: Permissions;
}): React.JSX.Element {
  return (
    <div className="xw-inspector-details">
      <span className="xw-eyebrow">Details</span>
      <div className="xw-kv-row">
        <span>Modified</span>
        <span className="xw-numeric">{file.modified ? formatDate(file.modified) : "—"}</span>
      </div>
      <div className="xw-kv-row">
        <span>Access</span>
        <span>{accessLabel(permissions)}</span>
      </div>
      <div className="xw-kv-row">
        <span>WebDAV</span>
        <Tooltip label={file.path} withArrow openDelay={400} closeDelay={100}>
          <span
            className="xw-numeric xw-kv-path"
            style={{
              display: "inline-block",
              maxWidth: 170,
              overflow: "hidden",
              textOverflow: "ellipsis",
              whiteSpace: "nowrap",
              verticalAlign: "bottom",
            }}
          >
            {file.path}
          </span>
        </Tooltip>
      </div>
    </div>
  );
}

/** Preview, identity, and metadata shared by the desktop rail and drawer. */
export function InspectorSummary({
  file,
  permissions,
  onClose,
}: {
  file: XwingFile;
  permissions: Permissions;
  onClose?: (() => void) | undefined;
}): React.JSX.Element {
  return (
    <Stack gap="md">
      <Group gap="sm" wrap="nowrap" align="center">
        <ThemeIcon size={38} radius={10} variant="light" color="violet" aria-hidden="true">
          {file.kind === "directory" ? (
            <IconFolder size={19} stroke={1.6} aria-hidden />
          ) : (
            <IconFile size={19} stroke={1.6} aria-hidden />
          )}
        </ThemeIcon>
        <Box miw={0} flex={1}>
          <Tooltip
            label={`${file.name}${file.kind === "directory" ? "/" : ""}`}
            withArrow
            openDelay={400}
            closeDelay={100}
          >
            <Text fz={14.5} fw={600} lh={1.25} truncate>
              {file.name}
              {file.kind === "directory" ? "/" : ""}
            </Text>
          </Tooltip>
          <Text fz={12} ff="monospace" c="var(--xw-text-muted)" truncate>
            {fileFormatLabel(file)} · {file.size === null ? "—" : formatBytes(file.size)}
          </Text>
        </Box>
        {onClose ? (
          <Tooltip label="Close details (Esc)" withArrow openDelay={400} closeDelay={100}>
            <ActionIcon
              variant="subtle"
              color="gray"
              size={30}
              aria-label="Close details"
              onClick={onClose}
            >
              <IconX size={15} stroke={1.6} aria-hidden />
            </ActionIcon>
          </Tooltip>
        ) : null}
      </Group>
      <Preview file={file} />
      <Details file={file} permissions={permissions} />
    </Stack>
  );
}

export interface InspectorActionsProps {
  file: XwingFile;
  canRename: boolean;
  canDelete: boolean;
  policyHint: string | undefined;
  onOpen: (file: XwingFile) => void;
  onRename: (file: XwingFile) => void;
  onDelete: (paths: string[]) => void;
  compact?: boolean;
}

const softButtonStyles = {
  root: {
    height: 38,
    borderRadius: 8,
    fontWeight: 600,
    justifyContent: "center",
  },
} as const;

export function InspectorActions({
  file,
  canRename,
  canDelete,
  policyHint,
  onOpen,
  onRename,
  onDelete,
  compact = false,
}: InspectorActionsProps): React.JSX.Element {
  const [copied, setCopied] = useState(false);

  const copyWebdav = async (): Promise<void> => {
    const url = new URL(file.path, window.location.origin).href;
    try {
      await navigator.clipboard.writeText(url);
    } catch {
      const input = document.createElement("input");
      input.value = url;
      document.body.appendChild(input);
      input.select();
      document.execCommand("copy");
      input.remove();
    }
    setCopied(true);
    window.setTimeout(() => setCopied(false), 1800);
  };

  const primaryLabel =
    file.kind === "directory" ? "Open folder" : file.editable ? "Open in Editor" : "Download file";

  const actions = (
    <>
      {file.kind === "directory" || file.editable ? (
        <MotionPress fill={!compact}>
          <Button
            size="sm"
            h={38}
            leftSection={
              file.kind === "directory" ? (
                <IconFolder size={15} stroke={1.6} aria-hidden />
              ) : (
                <IconExternalLink size={15} stroke={1.6} aria-hidden />
              )
            }
            onClick={() => onOpen(file)}
            styles={softButtonStyles}
            fullWidth={!compact}
          >
            {primaryLabel}
          </Button>
        </MotionPress>
      ) : null}
      <MotionPress fill={!compact}>
        <Button
          component="a"
          href={file.kind === "directory" ? `${file.path}?zip` : file.path}
          download={file.kind === "directory" ? `${file.name}.zip` : file.name}
          variant="default"
          size="sm"
          h={38}
          leftSection={<IconDownload size={15} stroke={1.6} aria-hidden />}
          className="xw-default-control"
          styles={softButtonStyles}
          fullWidth={!compact}
        >
          {file.kind === "directory" ? "Download ZIP" : "Download file"}
        </Button>
      </MotionPress>
      <Tooltip
        label={copied ? "Copied!" : "Copy WebDAV endpoint"}
        withArrow
        openDelay={400}
        closeDelay={100}
      >
        <MotionPress fill={!compact}>
          <Button
            variant="default"
            size="sm"
            h={38}
            leftSection={
              copied ? (
                <IconCheck size={15} stroke={1.6} aria-hidden />
              ) : (
                <IconCopy size={15} stroke={1.6} aria-hidden />
              )
            }
            className="xw-default-control"
            styles={softButtonStyles}
            fullWidth={!compact}
            onClick={() => void copyWebdav()}
          >
            Copy WebDAV URL
          </Button>
        </MotionPress>
      </Tooltip>
      <MotionPress fill={!compact}>
        <Button
          variant="default"
          size="sm"
          h={38}
          leftSection={<IconPencil size={15} stroke={1.6} aria-hidden />}
          disabled={!canRename}
          aria-describedby={!canRename ? policyHint : undefined}
          className="xw-default-control"
          styles={softButtonStyles}
          fullWidth={!compact}
          onClick={() => onRename(file)}
        >
          Rename
        </Button>
      </MotionPress>
      <MotionPress fill={!compact}>
        <Button
          variant="light"
          size="sm"
          h={38}
          leftSection={<IconTrash size={15} stroke={1.6} aria-hidden />}
          disabled={!canDelete}
          aria-describedby={!canDelete ? policyHint : undefined}
          className="xw-danger-soft"
          styles={softButtonStyles}
          fullWidth={!compact}
          onClick={() => onDelete([file.path])}
        >
          Move to trash
        </Button>
      </MotionPress>
    </>
  );

  return compact ? (
    <Group gap="xs" wrap="wrap">
      {actions}
    </Group>
  ) : (
    <Stack gap="xs">{actions}</Stack>
  );
}

/** 300px right rail (desktop) content: summary, hairline, pinned actions. */
export function InspectorPane({
  file,
  permissions,
  canRename,
  canDelete,
  policyHint,
  onOpen,
  onRename,
  onDelete,
  onClose,
}: {
  file: XwingFile;
  permissions: Permissions;
  canRename: boolean;
  canDelete: boolean;
  policyHint: string | undefined;
  onOpen: (file: XwingFile) => void;
  onRename: (file: XwingFile) => void;
  onDelete: (paths: string[]) => void;
  onClose?: (() => void) | undefined;
}): React.JSX.Element {
  return (
    <Stack gap="lg" h="100%" justify="space-between">
      <InspectorSummary file={file} permissions={permissions} onClose={onClose} />
      <div className="xw-inspector-actions">
        <InspectorActions
          file={file}
          canRename={canRename}
          canDelete={canDelete}
          policyHint={policyHint}
          onOpen={onOpen}
          onRename={onRename}
          onDelete={onDelete}
        />
      </div>
    </Stack>
  );
}
