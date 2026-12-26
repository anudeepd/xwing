import type React from "react";
import {
  IconFile,
  IconFileMusic,
  IconFileText,
  IconFileTypePdf,
  IconFileZip,
  IconFolder,
  IconMovie,
  IconPhoto,
} from "@tabler/icons-react";
import type { XwingFile } from "../../types";

const IMAGE_EXTENSION = /\.(avif|bmp|gif|ico|jpe?g|png|svg|webp)$/i;
const ARCHIVE_EXTENSION = /\.(7z|bz2|gz|rar|tar|tgz|xz|zip)$/i;
const PDF_EXTENSION = /\.pdf$/i;
const VIDEO_EXTENSION = /\.(avi|m4v|mkv|mov|mp4|webm)$/i;
const AUDIO_EXTENSION = /\.(aac|flac|m4a|mp3|ogg|wav)$/i;

type GlyphFile = Pick<XwingFile, "kind" | "name" | "editable">;

export function isImageFile(file: Pick<XwingFile, "kind" | "name">): boolean {
  return file.kind === "file" && IMAGE_EXTENSION.test(file.name);
}

const FORMAT_LABELS: Record<string, string> = {
  yml: "YAML",
  yaml: "YAML",
  md: "Markdown",
  markdown: "Markdown",
  conf: "Config",
  cfg: "Config",
  ini: "Config",
  toml: "TOML",
  json: "JSON",
  jsonl: "JSONL",
  txt: "Text",
  log: "Log",
  csv: "CSV",
  tsv: "TSV",
  html: "HTML",
  htm: "HTML",
  css: "CSS",
  js: "JavaScript",
  mjs: "JavaScript",
  ts: "TypeScript",
  tsx: "TypeScript",
  jsx: "JavaScript",
  py: "Python",
  rs: "Rust",
  sql: "SQL",
  sh: "Shell",
  xml: "XML",
  svg: "SVG",
  pdf: "PDF",
};

/** Short type label for the inspector and file metadata ("YAML", "Folder"). */
export function fileFormatLabel(file: GlyphFile): string {
  if (file.kind === "directory") return "Folder";
  if (PDF_EXTENSION.test(file.name)) return "PDF";
  if (IMAGE_EXTENSION.test(file.name)) return "Image";
  if (VIDEO_EXTENSION.test(file.name)) return "Video";
  if (AUDIO_EXTENSION.test(file.name)) return "Audio";
  if (ARCHIVE_EXTENSION.test(file.name)) return "Archive";
  const dot = file.name.lastIndexOf(".");
  const extension = dot >= 0 ? file.name.slice(dot + 1).toLowerCase() : "";
  const label = extension ? FORMAT_LABELS[extension] : undefined;
  if (label && Object.prototype.hasOwnProperty.call(FORMAT_LABELS, extension)) return label;
  if (file.editable) return "Text";
  return extension ? extension.toUpperCase() : "File";
}

function Glyph({ file, size }: { file: GlyphFile; size: number }): React.JSX.Element {
  if (file.kind === "directory") return <IconFolder size={size} stroke={1.6} />;
  if (IMAGE_EXTENSION.test(file.name)) return <IconPhoto size={size} stroke={1.6} />;
  if (PDF_EXTENSION.test(file.name)) return <IconFileTypePdf size={size} stroke={1.6} />;
  if (ARCHIVE_EXTENSION.test(file.name)) return <IconFileZip size={size} stroke={1.6} />;
  if (VIDEO_EXTENSION.test(file.name)) return <IconMovie size={size} stroke={1.6} />;
  if (AUDIO_EXTENSION.test(file.name)) return <IconFileMusic size={size} stroke={1.6} />;
  if (file.editable) return <IconFileText size={size} stroke={1.6} />;
  return <IconFile size={size} stroke={1.6} />;
}

/** Neutral stroke icon used in table rows, mobile rows and grid tiles. */
export function FileGlyph({
  file,
  size = 18,
  className,
}: {
  file: GlyphFile;
  size?: number;
  className?: string;
}): React.JSX.Element {
  return (
    <span className={className ? `xw-file-glyph ${className}` : "xw-file-glyph"} aria-hidden="true">
      <Glyph file={file} size={size} />
    </span>
  );
}
