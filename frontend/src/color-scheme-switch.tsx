import { ActionIcon, Tooltip, useMantineColorScheme } from "@mantine/core";
import { useMediaQuery } from "@mantine/hooks";
import { IconDeviceDesktop, IconMoon, IconSun } from "@tabler/icons-react";

type SchemePreference = "auto" | "light" | "dark";

const CYCLE: SchemePreference[] = ["auto", "light", "dark"];
const LABELS: Record<SchemePreference, string> = {
  auto: "Auto",
  light: "Light",
  dark: "Dark",
};
const NEXT: Record<SchemePreference, SchemePreference> = {
  auto: "light",
  light: "dark",
  dark: "auto",
};

function normalize(value: string | undefined): SchemePreference {
  return value === "light" || value === "dark" || value === "auto" ? value : "auto";
}

/**
 * DESIGN.md §2 & §5: one subtle top-bar ActionIcon per screen. Cycles
 * Auto → Light → Dark with a Mantine Tooltip; tooltips are disabled on coarse
 * pointers. Persists through the theme's `xwing-color-scheme` manager.
 */
export function ThemeToggle({ size = 36 }: { size?: number }): React.JSX.Element {
  const { colorScheme, setColorScheme } = useMantineColorScheme();
  const coarse = useMediaQuery("(pointer: coarse)", false);
  const current = normalize(colorScheme);
  const next = NEXT[current];
  const label = `Theme: ${LABELS[current]} · Click to cycle`;
  const Icon = current === "dark" ? IconMoon : current === "light" ? IconSun : IconDeviceDesktop;

  return (
    <Tooltip
      label={label}
      disabled={coarse}
      events={{ hover: !coarse, focus: !coarse, touch: false }}
      openDelay={400}
      closeDelay={100}
      withArrow
    >
      <ActionIcon
        variant="default"
        size={size}
        radius="md"
        className="xw-theme-toggle"
        aria-label={`${label}. Next: ${LABELS[next]}`}
        onClick={() => setColorScheme(CYCLE[(CYCLE.indexOf(current) + 1) % CYCLE.length]!)}
      >
        <Icon size={16} stroke={1.6} aria-hidden />
      </ActionIcon>
    </Tooltip>
  );
}

