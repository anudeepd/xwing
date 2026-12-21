/**
 * X-wing canonical Mantine v9 theme — DESIGN.md.
 * Tokens, typography, radii, component defaults and motion presets live here so
 * every screen (file browser, editor, admin console) renders the same
 * light/dark system. `Auto` follows the OS and persists under
 * `xwing-color-scheme` (see providers.tsx).
 */
import {
  createTheme,
  defaultVariantColorsResolver,
  parseThemeColor,
  type CSSVariablesResolver,
  type VariantColorsResolver,
} from "@mantine/core";
import type { CSSProperties } from "react";

type TransitionPreset = {
  out: CSSProperties;
  in: CSSProperties;
  transitionProperty: NonNullable<CSSProperties["transitionProperty"]>;
  common?: CSSProperties;
};

/* ── Palette ─────────────────────────────────────────────────────────────── */

/** DESIGN.md `colors.violet` — the one brand ramp. */
export const violet = [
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

/** Cool neutral ramp for light-mode controls and dividers. */
const gray = [
  "#ffffff",
  "#f1f3f7",
  "#e8ecf4",
  "#e2e6ef",
  "#d0d7e3",
  "#9aa5b8",
  "#646e85",
  "#3b4254",
  "#2a3044",
  "#11141d",
] as const;

/** Dark slate ramp: 0 text → 4 hairline → 6 panel → 7 canvas. */
const dark = [
  "#f3f4f8",
  "#d9dee8",
  "#b0b8cb",
  "#7d879e",
  "#2a3044",
  "#212636",
  "#11141d",
  "#0b0d13",
  "#07090d",
  "#040509",
] as const;

/* ── Motion presets (DESIGN.md §6) ──────────────────────────────────────── */

const EASE_OUT = "ease-out";

export const menuTransition: TransitionPreset = {
  out: { opacity: 0, transform: "translateY(-3px)" },
  in: { opacity: 1, transform: "translateY(0)" },
  transitionProperty: "opacity, transform",
};

export const modalTransition: TransitionPreset = {
  out: { opacity: 0, transform: "translateY(4px) scale(0.99)" },
  in: { opacity: 1, transform: "translateY(0) scale(1)" },
  transitionProperty: "opacity, transform",
};

export const drawerRightTransition: TransitionPreset = {
  out: { opacity: 0, transform: "translateX(12px)" },
  in: { opacity: 1, transform: "translateX(0)" },
  transitionProperty: "opacity, transform",
};

export const drawerLeftTransition: TransitionPreset = {
  out: { opacity: 0, transform: "translateX(-16px)" },
  in: { opacity: 1, transform: "translateX(0)" },
  transitionProperty: "opacity, transform",
};

export const sheetBottomTransition: TransitionPreset = {
  out: { opacity: 0, transform: "translateY(16px)" },
  in: { opacity: 1, transform: "translateY(0)" },
  transitionProperty: "opacity, transform",
};

const TOOLTIP_TRANSITION = {
  duration: 140,
  exitDuration: 120,
  timingFunction: EASE_OUT,
  transition: menuTransition,
};

const DRAWER_TRANSITION = {
  duration: 160,
  exitDuration: 120,
  timingFunction: EASE_OUT,
  transition: drawerRightTransition,
};

const MODAL_TRANSITION = {
  duration: 160,
  exitDuration: 120,
  timingFunction: EASE_OUT,
  transition: modalTransition,
};

/* ── Variant resolver ──────────────────────────────────────────────────── */

/** Primary actions are solid violet-6 in both schemes (violet-7 on hover),
 *  never a gradient or glow. Outline/dimmed accents use scheme-safe tones. */
const variantColorResolver: VariantColorsResolver = (input) => {
  const defaults = defaultVariantColorsResolver(input);
  const parsed = parseThemeColor({
    color: input.color ?? input.theme.primaryColor,
    theme: input.theme,
  });

  if (parsed.isThemeColor && parsed.color === "violet") {
    if (input.variant === "filled") {
      return {
        ...defaults,
        background: "var(--mantine-color-violet-filled)",
        hover: "var(--mantine-color-violet-filled-hover)",
        color: "var(--mantine-color-white)",
        hoverColor: "var(--mantine-color-white)",
      };
    }
    if (input.variant === "light") {
      return {
        ...defaults,
        background: "var(--mantine-color-violet-light)",
        hover: "var(--mantine-color-violet-light-hover)",
        color: "var(--mantine-color-violet-light-color)",
      };
    }
    if (input.variant === "outline") {
      return {
        ...defaults,
        color: "var(--mantine-color-violet-light-color)",
        border: "1px solid var(--mantine-color-violet-outline)",
      };
    }
  }

  return defaults;
};

/* ── Scheme tokens ─────────────────────────────────────────────────────── */

const SHARED_VARIABLES = {
  "--xw-radius-ctl": "8px",
  "--xw-radius-bar": "10px",
  "--xw-radius-card": "12px",
  "--xw-radius-auth": "14px",
  "--xw-tracking-eyebrow": "0.08em",
  "--xw-tabular": "tabular-nums",
  "--xw-z-base": "1",
  "--xw-z-sticky": "100",
  "--xw-z-chrome": "200",
  "--xw-z-float": "300",
  "--xw-z-modal": "400",
  "--xw-z-toast": "500",
  "--xw-dur-tap": "100ms",
  "--xw-dur-hover": "120ms",
  "--xw-dur-menu": "140ms",
  "--xw-dur-overlay": "160ms",
  "--xw-dur-sheet": "180ms",
  "--xw-ease-out": "ease-out",
} as const;

const LIGHT_VARIABLES = {
  "--xw-bg": "#f8f9fb",
  "--xw-panel": "#ffffff",
  "--xw-raised": "#f1f3f7",
  "--xw-hover": "#e8ecf4",
  "--xw-divider": "#e2e6ef",
  "--xw-border": "#d0d7e3",
  "--xw-border-hi": "#9aa5b8",
  "--xw-text": "#11141d",
  "--xw-text-sec": "#3b4254",
  "--xw-text-muted": "#646e85",
  "--xw-accent": "#7c3aed",
  "--xw-accent-hover": "#6d28d9",
  "--xw-accent-tint": "#f3effe",
  "--xw-accent-text": "#6d28d9",
  "--xw-focus": "#7c3aed",
  "--xw-code-bg": "#f4f6fa",
  "--xw-success-bg": "#e6fcf5",
  "--xw-success-text": "#087f5b",
  "--xw-success-solid": "#0ca678",
  "--xw-warning-bg": "#fff9db",
  "--xw-warning-text": "#b45309",
  "--xw-warning-solid": "#e67700",
  "--xw-danger-bg": "#fff5f5",
  "--xw-danger-text": "#c92a2a",
  "--xw-danger-solid": "#e03131",
  "--xw-code-comment": "#646e85",
  "--xw-code-key": "#6d28d9",
  "--xw-code-string": "#087f5b",
  "--xw-code-number": "#b45309",
  "--xw-code-keyword": "#3b4254",
  "--xw-code-active": "#f1f3f7",
  // Mantine scheme variables
  "--mantine-color-body": "#f8f9fb",
  "--mantine-color-default": "#ffffff",
  "--mantine-color-default-border": "#d0d7e3",
  "--mantine-color-default-hover": "#e8ecf4",
  "--mantine-color-text": "#11141d",
  "--mantine-color-dimmed": "#3b4254",
  "--mantine-color-placeholder": "#646e85",
  "--mantine-color-anchor": "#7c3aed",
  "--mantine-color-error": "#c92a2a",
  "--mantine-color-success": "#087f5b",
  "--mantine-color-warning": "#b45309",
  "--mantine-color-violet-filled": "#7c3aed",
  "--mantine-color-violet-filled-hover": "#6d28d9",
  "--mantine-color-violet-light": "#f3effe",
  "--mantine-color-violet-light-hover": "#e9e1fd",
  "--mantine-color-violet-light-color": "#6d28d9",
  "--mantine-color-violet-outline": "#7c3aed",
  "--mantine-color-violet-outline-hover": "rgba(124, 58, 237, 0.06)",
  "--mantine-color-gray-4": "#d0d7e3",
} as const;

const DARK_VARIABLES = {
  "--xw-bg": "#0b0d13",
  "--xw-panel": "#11141d",
  "--xw-raised": "#181c28",
  "--xw-hover": "#212636",
  "--xw-divider": "#1f2433",
  "--xw-border": "#2a3044",
  "--xw-border-hi": "#3b445e",
  "--xw-text": "#f3f4f8",
  "--xw-text-sec": "#b0b8cb",
  "--xw-text-muted": "#7d879e",
  "--xw-accent": "#7c3aed",
  "--xw-accent-hover": "#6d28d9",
  "--xw-accent-tint": "#1e1736",
  "--xw-accent-text": "#c4b5fd",
  "--xw-focus": "#a78bfa",
  "--xw-code-bg": "#090b10",
  "--xw-success-bg": "#0f2924",
  "--xw-success-text": "#63e6be",
  "--xw-success-solid": "#12b886",
  "--xw-warning-bg": "#2b200c",
  "--xw-warning-text": "#ffd43b",
  "--xw-warning-solid": "#f59f00",
  "--xw-danger-bg": "#30161c",
  "--xw-danger-text": "#ff8787",
  "--xw-danger-solid": "#e03131",
  "--xw-code-comment": "#7d879e",
  "--xw-code-key": "#c4b5fd",
  "--xw-code-string": "#63e6be",
  "--xw-code-number": "#ffd43b",
  "--xw-code-keyword": "#b0b8cb",
  "--xw-code-active": "#181c28",
  // Mantine scheme variables
  "--mantine-color-body": "#0b0d13",
  "--mantine-color-default": "#11141d",
  "--mantine-color-default-border": "#2a3044",
  "--mantine-color-default-hover": "#212636",
  "--mantine-color-text": "#f3f4f8",
  "--mantine-color-dimmed": "#b0b8cb",
  "--mantine-color-placeholder": "#7d879e",
  "--mantine-color-anchor": "#c4b5fd",
  "--mantine-color-error": "#ff8787",
  "--mantine-color-success": "#63e6be",
  "--mantine-color-warning": "#ffd43b",
  "--mantine-color-violet-filled": "#7c3aed",
  "--mantine-color-violet-filled-hover": "#6d28d9",
  "--mantine-color-violet-light": "#1e1736",
  "--mantine-color-violet-light-hover": "#261c45",
  "--mantine-color-violet-light-color": "#c4b5fd",
  "--mantine-color-violet-outline": "#8b5cf6",
  "--mantine-color-violet-outline-hover": "rgba(139, 92, 246, 0.08)",
  "--mantine-color-dark-4": "#2a3044",
} as const;

export const cssVariablesResolver: CSSVariablesResolver = () => ({
  variables: { ...SHARED_VARIABLES },
  light: { ...LIGHT_VARIABLES },
  dark: { ...DARK_VARIABLES },
});

/* ── Theme ─────────────────────────────────────────────────────────────── */

export const theme = createTheme({
  colors: { violet: [...violet], gray: [...gray], dark: [...dark] },
  primaryColor: "violet",
  // Filled controls resolve through variantColorResolver to violet-6; the
  // primary shade still powers Mantine's focus outlines (violet-6 light /
  // violet-4 dark — DESIGN.md --xw-focus).
  primaryShade: { light: 6, dark: 4 },
  autoContrast: true,
  luminanceThreshold: 0.3,
  breakpoints: { xs: "36em", sm: "40em", md: "64em", lg: "75em", xl: "88em" },
  fontFamily: '"Inter", system-ui, -apple-system, sans-serif',
  fontFamilyMonospace: '"JetBrains Mono", Menlo, ui-monospace, monospace',
  headings: {
    fontFamily: '"Inter", system-ui, -apple-system, sans-serif',
    fontWeight: "700",
    textWrap: "balance",
  },
  fontWeights: { regular: "400", medium: "500", semibold: "600", bold: "700" },
  fontSizes: { xs: "11px", sm: "12px", md: "13px", lg: "16px", xl: "20px" },
  lineHeights: { xs: "1.2", sm: "1.35", md: "1.45", lg: "1.35", xl: "1.25" },
  radius: { xs: "4px", sm: "6px", md: "8px", lg: "12px", xl: "14px" },
  defaultRadius: "md",
  cursorType: "pointer",
  respectReducedMotion: true,
  variantColorResolver,
  components: {
    Button: { defaultProps: { variant: "filled", color: "violet" } },
    ActionIcon: { defaultProps: { variant: "default", color: "gray" } },
    Tooltip: {
      defaultProps: {
        openDelay: 400,
        closeDelay: 100,
        withArrow: true,
        multiline: true,
        maw: "min(360px, calc(100vw - 24px))",
        events: { hover: true, focus: true, touch: true },
        radius: "sm",
        offset: 6,
        zIndex: 360,
        transitionProps: TOOLTIP_TRANSITION,
      },
      styles: {
        tooltip: {
          backgroundColor: "var(--xw-raised)",
          border: "1px solid var(--xw-border-hi)",
          color: "var(--xw-text)",
          fontSize: "11px",
          fontWeight: 500,
          lineHeight: 1.35,
          padding: "5px 8px",
        },
        arrow: {
          backgroundColor: "var(--xw-raised)",
          border: "1px solid var(--xw-border-hi)",
        },
      },
    },
    Menu: {
      defaultProps: {
        zIndex: 300,
        radius: "md",
        transitionProps: {
          duration: 140,
          exitDuration: 120,
          timingFunction: EASE_OUT,
          transition: menuTransition,
        },
      },
      styles: {
        dropdown: {
          backgroundColor: "var(--xw-panel)",
          border: "1px solid var(--xw-divider)",
          boxShadow: "var(--xw-shadow-float)",
        },
      },
    },
    Popover: {
      defaultProps: {
        zIndex: 300,
        radius: "md",
        transitionProps: {
          duration: 140,
          exitDuration: 120,
          timingFunction: EASE_OUT,
          transition: menuTransition,
        },
      },
      styles: {
        dropdown: {
          backgroundColor: "var(--xw-panel)",
          border: "1px solid var(--xw-divider)",
          boxShadow: "var(--xw-shadow-float)",
        },
      },
    },
    Modal: {
      defaultProps: {
        centered: true,
        radius: "lg",
        zIndex: 400,
        transitionProps: MODAL_TRANSITION,
        // Mantine scroll-lock injects an un-nonced style; keep scroll natural.
        lockScroll: false,
      },
    },
    Drawer: {
      defaultProps: {
        zIndex: 300,
        lockScroll: false,
        transitionProps: DRAWER_TRANSITION,
      },
    },
    Table: {
      styles: {
        table: { fontVariantNumeric: "tabular-nums" },
      },
    },
    Kbd: {
      styles: {
        root: {
          border: "1px solid var(--xw-border)",
          borderBottomWidth: 2,
          backgroundColor: "var(--xw-raised)",
          color: "var(--xw-text-sec)",
          fontFamily: "var(--mantine-font-family-monospace)",
          fontSize: "11px",
          paddingInline: 5,
          borderRadius: 4,
          lineHeight: 1.4,
        },
      },
    },
  },
});
