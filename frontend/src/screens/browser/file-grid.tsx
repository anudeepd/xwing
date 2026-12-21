import { Box, SimpleGrid, Stack, Text, UnstyledButton } from "@mantine/core";
import type { KeyboardEvent } from "react";
import type React from "react";
import type { RowSelectionState } from "@tanstack/react-table";
import { formatBytes } from "../../format";
import type { XwingFile } from "../../types";
import { FileGlyph, fileFormatLabel } from "./file-visual";

const SHORT_DATE = new Intl.DateTimeFormat(undefined, {
  month: "short",
  day: "numeric",
});

export interface FileGridProps {
  files: XwingFile[];
  rowSelection: RowSelectionState;
  onSelect: (file: XwingFile, event?: React.MouseEvent) => void;
  onToggleSelect?: (file: XwingFile) => void;
  onOpen: (file: XwingFile) => void;
  onRename: (file: XwingFile) => void;
  canRename: boolean;
  emptyState: React.ReactNode;
}

function tileFocus(event: KeyboardEvent<HTMLElement>, step: number): void {
  const container = event.currentTarget.closest("[data-file-grid]");
  if (!container) return;
  const tiles = [...container.querySelectorAll<HTMLElement>("[data-grid-index]")];
  const index = Number(event.currentTarget.dataset.gridIndex ?? "-1");
  tiles[Math.min(Math.max(index + step, 0), tiles.length - 1)]?.focus();
}

/** Responsive tile view sharing the list's single selection model. */
export function FileGrid({
  files,
  rowSelection,
  onSelect,
  onToggleSelect,
  onOpen,
  emptyState,
}: FileGridProps): React.JSX.Element {
  if (!files.length) return <>{emptyState}</>;

  return (
    <SimpleGrid
      data-file-grid
      role="group"
      aria-label="Files"
      cols={{ base: 1, xs: 2, sm: 3, md: 2, lg: 3, xl: 4 }}
      spacing="sm"
      p={2}
    >
      {files.map((file, index) => {
        const selected = Boolean(rowSelection[file.path]);
        return (
          <UnstyledButton
            key={file.path}
            className="xw-file-tile"
            data-grid-index={index}
            data-path={file.path}
            aria-label={`${file.name}${file.kind === "directory" ? " folder" : " file"}`}
            aria-pressed={selected}
            p="md"
            bdrs={10}
            bd={selected ? "1px solid var(--xw-accent)" : "1px solid var(--xw-divider)"}
            bg={selected ? "var(--xw-accent-tint)" : "var(--xw-panel)"}
            onMouseDown={(event) => {
              if (event.shiftKey || event.detail > 1) event.preventDefault();
            }}
            onClick={(event) => onSelect(file, event)}
            onDoubleClick={() => onOpen(file)}
            onKeyDown={(event) => {
              if (event.target !== event.currentTarget) return;
              if (event.key === "Enter") {
                event.preventDefault();
                onOpen(file);
              } else if (event.key === " ") {
                event.preventDefault();
                if (onToggleSelect) onToggleSelect(file);
                else onSelect(file);
              } else if (event.key === "ArrowRight" || event.key === "ArrowDown") {
                event.preventDefault();
                tileFocus(event, 1);
              } else if (event.key === "ArrowLeft" || event.key === "ArrowUp") {
                event.preventDefault();
                tileFocus(event, -1);
              } else if (event.key === "Home") {
                event.preventDefault();
                tileFocus(event, -index);
              } else if (event.key === "End") {
                event.preventDefault();
                tileFocus(event, files.length);
              }
            }}
          >
            <Stack gap="xs" align="flex-start">
              <Box className="xw-tile-glyph">
                <FileGlyph file={file} size={30} />
              </Box>
              <Text
                fz={13}
                fw={600}
                lineClamp={2}
                ta="left"
                w="100%"
                style={{ overflowWrap: "anywhere" }}
              >
                {file.name}
                {file.kind === "directory" ? "/" : ""}
              </Text>
              <Text fz={12} ff="monospace" c="var(--xw-text-muted)" truncate w="100%" ta="left">
                {file.kind === "directory"
                  ? `${fileFormatLabel(file)} · ${file.modified ? SHORT_DATE.format(new Date(file.modified)) : "—"}`
                  : `${file.size === null ? "—" : formatBytes(file.size)} · ${
                      file.modified ? SHORT_DATE.format(new Date(file.modified)) : "—"
                    }`}
              </Text>
            </Stack>
          </UnstyledButton>
        );
      })}
    </SimpleGrid>
  );
}
