import { useState, type ReactNode } from "react";
import { MantineProvider, localStorageColorSchemeManager } from "@mantine/core";
import { ModalsProvider } from "@mantine/modals";
import { Notifications } from "@mantine/notifications";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { theme } from "./theme";

/**
 * A fresh TanStack Query client for one app root. Exported so tests and the
 * three page entries can create (and, in tests, discard) a client explicitly
 * instead of sharing a module-level singleton across roots.
 */
export function createAppQueryClient(): QueryClient {
  return new QueryClient({
    defaultOptions: {
      queries: {
        retry: 1,
      },
    },
  });
}

export interface ProvidersProps {
  children: ReactNode;
  /** Shared query client; one is created for this tree when omitted. */
  client?: QueryClient;
}

/**
 * The provider stack every React root mounts:
 * Mantine (theme + colour scheme) → TanStack Query → modals + notifications.
 *
 * CSP notes: `withCssVariables={false}` stops Mantine injecting a runtime
 * `<style>` tag for theme variables — those are generated at build time into
 * `mantine-vars.css` — and `deduplicateInlineStyles={false}` stops it hoisting
 * deduplicated inline styles into `<style>` tags under React 19.
 * `withGlobalClasses={false}` stops the remaining runtime `<style>` Mantine
 * injects for its `visibleFrom`/`hiddenFrom` utilities; those rules are
 * shipped at build time in `style.css` instead. The colour
 * scheme manager's default local-storage key (`mantine-color-scheme-value`)
 * is the same key `color-scheme.ts` reads before first paint, with `auto`
 * (the OS preference) as the default scheme. This module deliberately does
 * not import `color-scheme.ts`: that would turn the `<head>` bootstrap entry
 * into a shared ES-module chunk a classic script cannot execute.
 */
export function Providers({ children, client }: ProvidersProps): React.JSX.Element {
  const [ownClient] = useState<QueryClient>(() => createAppQueryClient());
  return (
    <MantineProvider
      theme={theme}
      colorSchemeManager={localStorageColorSchemeManager()}
      defaultColorScheme="auto"
      withCssVariables={false}
      withGlobalClasses={false}
      deduplicateInlineStyles={false}
    >
      <QueryClientProvider client={client ?? ownClient}>
        <ModalsProvider>{children}</ModalsProvider>
        <Notifications position="bottom-right" />
      </QueryClientProvider>
    </MantineProvider>
  );
}

export default Providers;
