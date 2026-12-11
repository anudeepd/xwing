import { useEffect } from "react";
import { ActionIcon, Menu, useComputedColorScheme, useMantineColorScheme } from "@mantine/core";
import {
  IconCheck,
  IconDeviceDesktop,
  IconMoon,
  IconSun,
} from "@tabler/icons-react";
import type { StoredScheme } from "./color-scheme";

const OPTIONS: ReadonlyArray<{
  value: StoredScheme;
  label: string;
  Icon: typeof IconSun;
}> = [
  { value: "light", label: "Light", Icon: IconSun },
  { value: "dark", label: "Dark", Icon: IconMoon },
  { value: "auto", label: "System", Icon: IconDeviceDesktop },
];

/**
 * Keep `<meta name="theme-color">` on the resolved scheme after a toggle.
 * Deliberately duplicated from `syncThemeColor` in `color-scheme.ts`: that
 * module is built as a classic `<script>` entry, so this module must not
 * runtime-import it (the `import type` above is erased). Keep the two in
 * sync. The media-scoped template metas remain the JS-off fallback.
 */
function syncThemeColor(resolved: string): void {
  try {
    const head = document.head;
    if (!head) return;
    let meta = document.querySelector<HTMLMetaElement>(
      'meta[name="theme-color"][data-xw-active="true"]',
    );
    if (!meta) {
      meta = document.createElement("meta");
      meta.setAttribute("name", "theme-color");
      meta.setAttribute("data-xw-active", "true");
      head.insertBefore(meta, head.firstChild);
    }
    meta.setAttribute("content", resolved === "dark" ? "#080b12" : "#f7f6fa");
    meta.removeAttribute("media");
  } catch {
    // Cosmetic only; a missing or throwing DOM must not break the toggle.
  }
}

/**
 * Colour-theme picker for the app header: one `ActionIcon` trigger opening a
 * Mantine `Menu` with Light / Dark / System. The active mode carries a check
 * on its right; the trigger icon follows the *resolved* scheme (Sun in light,
 * Moon in dark) so `auto` still reads correctly for the current OS setting.
 */
export function ThemeToggle(): React.JSX.Element {
  // keepTransitions: without it, Mantine's setColorScheme injects a
  // nonce-less <style> that suppresses transitions for 10ms — which the
  // `style-src 'self'` CSP refuses on every theme switch. The brief colour
  // cross-fade is the honest trade.
  const { colorScheme, setColorScheme } = useMantineColorScheme({ keepTransitions: true });
  const computedColorScheme = useComputedColorScheme("dark");
  const TriggerIcon = computedColorScheme === "dark" ? IconMoon : IconSun;

  // Keyed on the computed scheme, so OS changes while on System sync the
  // meta too; the click handler only records the stored choice.
  useEffect(() => {
    syncThemeColor(computedColorScheme);
  }, [computedColorScheme]);

  return (
    <Menu position="bottom-end" withinPortal={false}>
      <Menu.Target>
        <ActionIcon
          variant="subtle"
          color="gray"
          size="lg"
          aria-label="Color theme"
          title="Color theme"
        >
          <TriggerIcon size={18} stroke={1.8} aria-hidden />
        </ActionIcon>
      </Menu.Target>
      <Menu.Dropdown>
        {OPTIONS.map(({ value, label, Icon }) => (
          <Menu.Item
            key={value}
            leftSection={<Icon size={16} stroke={1.8} aria-hidden />}
            rightSection={
              colorScheme === value ? (
                <IconCheck size={16} stroke={1.8} aria-hidden />
              ) : undefined
            }
            onClick={() => setColorScheme(value)}
            aria-current={colorScheme === value ? "true" : undefined}
          >
            {label}
          </Menu.Item>
        ))}
      </Menu.Dropdown>
    </Menu>
  );
}

export default ThemeToggle;
