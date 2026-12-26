import type { CSSProperties, ReactNode } from "react";
import { m } from "motion/react";

/** Immediate view swap: opacity + y only, 120ms ease-out (never mode="wait"). */
export const tabSwap = {
  initial: { opacity: 0, y: 3 },
  animate: { opacity: 1, y: 0 },
  transition: { duration: 0.12, ease: "easeOut" as const },
};

/** Immediate content swap for views, folders and inspector data. */
export const contentSwap = {
  initial: { opacity: 0, y: 3 },
  animate: { opacity: 1, y: 0 },
  transition: { duration: 0.12, ease: "easeOut" as const },
};

/** DESIGN.md §6 button press: whileTap scale 0.98, 100ms ease-out. */
export function MotionPress({
  children,
  style,
  fill = false,
}: {
  children: ReactNode;
  style?: CSSProperties;
  fill?: boolean;
}): React.JSX.Element {
  const base: CSSProperties = {
    display: fill ? "flex" : "inline-flex",
    ...(fill ? { width: "100%" } : {}),
    ...(style ?? {}),
  };
  return (
    <m.div
      whileTap={{ scale: 0.98 }}
      tabIndex={-1}
      transition={{ duration: 0.1, ease: "easeOut" }}
      style={base as never}
    >
      {children}
    </m.div>
  );
}

/** DESIGN.md §6 focus ring / nav active: 120ms opacity enter. */
export function ActiveIndicator({
  children,
  style,
}: {
  children?: ReactNode;
  style?: CSSProperties;
}): React.JSX.Element {
  return (
    <m.div
      aria-hidden={children === undefined ? true : undefined}
      initial={{ opacity: 0 }}
      animate={{ opacity: 1 }}
      transition={{ duration: 0.12, ease: "easeOut" }}
      style={style as never}
    >
      {children}
    </m.div>
  );
}
