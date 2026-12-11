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
