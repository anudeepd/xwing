import { ThemeIcon } from "@mantine/core";
import {
  IconArchive,
  IconFile,
  IconFileCode,
  IconFileText,
  IconFileTypePdf,
  IconFileZip,
  IconFolderFilled,
  IconMusic,
  IconPhoto,
  IconVideo,
} from "@tabler/icons-react";
import type { XwingFile } from "../../types";

interface IconKind {
  Icon: typeof IconFile;
  color: string;
}

const IMAGE_EXTENSIONS = new Set(["png", "jpg", "jpeg", "gif", "webp", "svg", "avif", "bmp", "ico", "heic", "tiff", "tif"]);
const ARCHIVE_EXTENSIONS = new Set(["zip", "tar", "gz", "bz2", "xz", "7z", "rar", "tgz", "zst"]);
const AUDIO_EXTENSIONS = new Set(["mp3", "wav", "flac", "ogg", "m4a", "aac", "opus"]);
const VIDEO_EXTENSIONS = new Set(["mp4", "mov", "mkv", "webm", "avi", "m4v"]);
const CODE_EXTENSIONS = new Set([
  "js", "mjs", "cjs", "ts", "tsx", "jsx", "json", "css", "scss", "html", "htm",
  "xml", "yml", "yaml", "toml", "rs", "py", "go", "java", "c", "h", "cpp", "cc",
  "hpp", "sh", "bash", "sql", "php", "rb", "swift", "kt", "lua", "pl", "r",
]);
const TEXT_EXTENSIONS = new Set(["txt", "md", "markdown", "log", "csv", "ini", "cfg", "conf"]);

function extensionOf(name: string): string {
  const lower = name.toLowerCase();
  // `.tar.gz` and friends: the last segment is the meaningful one.
  const dot = lower.lastIndexOf(".");
  return dot > 0 ? lower.slice(dot + 1) : "";
}

/**
 * Pick the icon and tint for a listing entry. Folders read warm amber; code
 * and other editable files take the X-wing violet; media, images, archives
 * and PDFs get their own quiet hues, and everything else stays neutral.
 */
function iconKindFor(file: XwingFile): IconKind {
  if (file.kind === "directory") return { Icon: IconFolderFilled, color: "yellow" };
  const ext = extensionOf(file.name);
  if (ext === "pdf") return { Icon: IconFileTypePdf, color: "red" };
  if (ARCHIVE_EXTENSIONS.has(ext)) {
    return { Icon: ext === "zip" ? IconFileZip : IconArchive, color: "orange" };
  }
  if (IMAGE_EXTENSIONS.has(ext)) return { Icon: IconPhoto, color: "cyan" };
  if (AUDIO_EXTENSIONS.has(ext)) return { Icon: IconMusic, color: "indigo" };
  if (VIDEO_EXTENSIONS.has(ext)) return { Icon: IconVideo, color: "indigo" };
  if (CODE_EXTENSIONS.has(ext) || file.editable) return { Icon: IconFileCode, color: "xwing" };
  if (TEXT_EXTENSIONS.has(ext)) return { Icon: IconFileText, color: "gray" };
  return { Icon: IconFile, color: "gray" };
}

export interface FileIconProps {
  file: XwingFile;
  size?: number;
}

/** The listing's per-file icon: a tinted Tabler glyph in a Mantine ThemeIcon. */
export function FileIcon({ file, size = 18 }: FileIconProps): React.JSX.Element {
  const { Icon, color } = iconKindFor(file);
  return (
    <ThemeIcon color={color} variant="light" size={24} radius="sm" aria-hidden>
      <Icon size={size} stroke={1.8} />
    </ThemeIcon>
  );
}

export default FileIcon;
