import { Box } from "@mantine/core";
import { m } from "motion/react";

const TONES = {
  accent: "var(--xw-accent)",
  success: "var(--xw-success-solid)",
  warning: "var(--xw-warning-solid)",
  danger: "var(--xw-danger-solid)",
} as const;

export interface AnimatedProgressProps {
  /** 0–100. Values outside are clamped. */
  value: number;
  label: string;
  tone?: keyof typeof TONES;
  height?: number;
}

/**
 * DESIGN.md §6 Progress Bar Fill: scaleX(0 → progress) from the left edge,
 * transform-only, 160ms ease-out. The accessible progressbar lives on the
 * track so the filling bar stays decorative.
 */
export function AnimatedProgress({
  value,
  label,
  tone = "accent",
  height = 5,
}: AnimatedProgressProps): React.JSX.Element {
  const clamped = Number.isFinite(value) ? Math.min(100, Math.max(0, value)) : 0;
  return (
    <Box
      role="progressbar"
      aria-label={label}
      aria-valuemin={0}
      aria-valuemax={100}
      aria-valuenow={Math.round(clamped)}
      h={height}
      w="100%"
      style={{ background: "var(--xw-divider)", borderRadius: 999, overflow: "hidden" }}
    >
      <m.div
        aria-hidden="true"
        style={{
          width: "100%",
          height: "100%",
          borderRadius: 999,
          background: TONES[tone],
          transformOrigin: "left center",
        }}
        initial={{ scaleX: 0 }}
        animate={{ scaleX: clamped / 100 }}
        transition={{ duration: 0.16, ease: "easeOut" }}
      />
    </Box>
  );
}
