import { createTheme } from "@mantine/core";

/**
 * X-wing's Mantine theme.
 *
 * The `xwing` scale preserves the violet the app has always used: shade 6 is
 * the light-mode primary (`#7c3aed`) and shade 5 (`#8b5cf6`) is the dark-mode
 * primary, so `primaryShade: { light: 6, dark: 5 }` keeps the filled controls
 * on the same violet in both schemes. The `dark` scale is a quiet slate ramp
 * for surfaces and text rather than Mantine's default, so panels sit close to
 * the `--xw-*` tokens in `style.css`.
 */
export const xwingColors = [
  "#f5f3ff",
  "#ede9fe",
  "#ddd6fe",
  "#c4b5fd",
  "#a78bfa",
  "#8b5cf6",
  "#7c3aed",
  "#6d28d9",
  "#5b21b6",
  "#4c1d95",
] as const;

export const darkColors = [
  "#e2e8f0",
  "#cbd5e1",
  "#94a3b8",
  "#64748b",
  "#334155",
  "#1e293b",
  "#131a2a",
  "#0d121f",
  "#080b12",
  "#05070c",
] as const;

const fontFamily = "Inter, system-ui, -apple-system, 'Segoe UI', sans-serif";

export const theme = createTheme({
  colors: {
    xwing: [...xwingColors],
    dark: [...darkColors],
  },
  primaryColor: "xwing",
  primaryShade: { light: 6, dark: 5 },
  fontFamily,
  fontFamilyMonospace: "'JetBrains Mono', ui-monospace, SFMono-Regular, monospace",
  headings: {
    fontFamily,
    fontWeight: "650",
  },
  defaultRadius: "md",
  cursorType: "pointer",
  autoContrast: true,
  black: "#11101d",
  white: "#ffffff",
  components: {
    Button: {
      defaultProps: {
        radius: "md",
      },
    },
    ActionIcon: {
      defaultProps: {
        radius: "md",
      },
    },
    Modal: {
      defaultProps: {
        centered: true,
        radius: "lg",
      },
    },
    Paper: {
      defaultProps: {
        radius: "md",
      },
    },
    Tooltip: {
      defaultProps: {
        openDelay: 280,
        radius: "md",
      },
    },
    Badge: {
      defaultProps: {
        radius: "md",
      },
    },
    Menu: {
      defaultProps: {
        radius: "md",
        shadow: "md",
      },
    },
    TextInput: {
      defaultProps: {
        radius: "md",
      },
    },
  },
});

export default theme;
