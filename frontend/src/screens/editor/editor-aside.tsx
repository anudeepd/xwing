import { ActionIcon, Box, Skeleton, Stack, Text, Tooltip, UnstyledButton } from "@mantine/core";
import { useQuery } from "@tanstack/react-query";
import { IconCode, IconFileText, IconX } from "@tabler/icons-react";
import type React from "react";
import type { XwingFile } from "../../types";
import { fetchDirectory } from "../browser/api";

const CODE_EXTENSIONS: Record<string, true> = {
  py: true,
  js: true,
  jsx: true,
  ts: true,
  tsx: true,
  html: true,
  htm: true,
  css: true,
  json: true,
  yaml: true,
  yml: true,
  md: true,
  xml: true,
  svg: true,
  sql: true,
  sh: true,
  bash: true,
  zsh: true,
  toml: true,
  conf: true,
  log: true,
  txt: true,
};

function fileExtension(name: string): string {
  const dot = name.lastIndexOf(".");
  return dot > 0 ? name.slice(dot + 1).toLowerCase() : "";
}

export interface FolderFilesSidebarProps {
  directory: string;
  currentPath: string;
  onOpenFile: (file: XwingFile) => void;
  onClose?: () => void;
}

/**
 * Collapsible 240px "Folder Files" sibling rail (DESIGN.md §8.2). Lists the
 * editable siblings in the open file's directory; clicking one routes through
 * the same unsaved-changes guard as Back.
 */
export function FolderFilesSidebar({
  directory,
  currentPath,
  onOpenFile,
  onClose,
}: FolderFilesSidebarProps): React.JSX.Element {
  const listing = useQuery({
    queryKey: ["editor-folder", directory],
    queryFn: ({ signal }) => fetchDirectory(directory, signal),
    staleTime: 15_000,
    retry: false,
  });

  const files = (listing.data?.files ?? [])
    .filter((file) => file.kind === "file" && (file.editable || file.path === currentPath))
    .slice()
    .sort((a, b) => a.name.localeCompare(b.name));

  return (
    <Box component="nav" className="xw-folder-files" aria-label="Folder files" h="100%">
      <Box className="xw-folder-files-head">
        <Text className="xw-eyebrow">Folder Files</Text>
        {onClose ? (
          <Tooltip label="Close folder files" withArrow openDelay={400} closeDelay={100}>
            <ActionIcon
              variant="subtle"
              color="gray"
              size={30}
              aria-label="Close folder files"
              onClick={onClose}
            >
              <IconX size={15} aria-hidden />
            </ActionIcon>
          </Tooltip>
        ) : null}
      </Box>
      <Box className="xw-folder-files-list">
        {listing.isPending ? (
          <Stack gap={8} p="sm" aria-busy="true">
            {[0, 1, 2].map((i) => (
              <Skeleton key={i} height={28} radius="sm" />
            ))}
          </Stack>
        ) : listing.isError ? (
          <Text fz={12} c="var(--xw-text-muted)" p="sm">
            Folder listing unavailable
          </Text>
        ) : files.length === 0 ? (
          <Text fz={12} c="var(--xw-text-muted)" p="sm">
            No other files
          </Text>
        ) : (
          <div role="list" aria-label="Editable files">
            {files.map((file) => {
              const active = file.path === currentPath;
              return (
                <div key={file.path} role="listitem">
                  <UnstyledButton
                    component="a"
                    href={`${file.path}?edit`}
                    className="xw-folder-file"
                    aria-current={active ? "page" : undefined}
                    title={file.name}
                    onClick={(event) => {
                      if (
                        event.metaKey ||
                        event.ctrlKey ||
                        event.shiftKey ||
                        event.altKey ||
                        event.button !== 0
                      ) {
                        return;
                      }
                      event.preventDefault();
                      if (!active) onOpenFile(file);
                    }}
                  >
                    <span className="xw-folder-file-icon" aria-hidden="true">
                      {CODE_EXTENSIONS[fileExtension(file.name)] ? (
                        <IconCode size={14} stroke={1.6} aria-hidden />
                      ) : (
                        <IconFileText size={14} stroke={1.6} aria-hidden />
                      )}
                    </span>
                    <span className="xw-folder-file-name">{file.name}</span>
                  </UnstyledButton>
                </div>
              );
            })}
          </div>
        )}
      </Box>
    </Box>
  );
}
