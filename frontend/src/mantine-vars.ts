import {
  DEFAULT_THEME,
  convertCssVariables,
  defaultCssVariablesResolver,
  mergeMantineTheme,
  type CSSVariablesResolver,
} from "@mantine/core";
import { theme } from "./theme";

/**
 * Build-time CSS variables for the CSP-safe Mantine setup.
 *
 * `MantineProvider` runs with `withCssVariables={false}` because the strict
 * CSP (`style-src 'self'`) forbids the runtime `<style>` tag Mantine would
 * otherwise inject. Instead `scripts/gen-mantine-vars.mjs` bundles this
 * module, calls `renderVars()`, and writes the result to `mantine-vars.css`,
 * which `style.css` imports. The generated selectors are Mantine's own
 * (`:root[data-mantine-color-scheme="dark"]` / `["light"]`), so the variables
 * follow the attribute `color-scheme.ts` sets before first paint.
 *
 * There is no custom resolver today: `defaultCssVariablesResolver` already
 * emits the `xwing` and `dark` scales from the merged theme. If a component
 * ever needs scheme-specific variables beyond the defaults, wrap the default
 * resolver here (keeping its output) rather than forking it.
 */
const resolver: CSSVariablesResolver = defaultCssVariablesResolver;

export function renderVars(): string {
  const mergedTheme = mergeMantineTheme(DEFAULT_THEME, theme);
  return `${convertCssVariables(resolver(mergedTheme))}\n`;
}

export default renderVars;
