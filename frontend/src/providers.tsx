import { MantineProvider, localStorageColorSchemeManager } from "@mantine/core";
import { ModalsProvider } from "@mantine/modals";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { LazyMotion, MotionConfig, domAnimation } from "motion/react";
import { useEffect, type ReactNode } from "react";
import { useComputedColorScheme } from "@mantine/core";
import { cssVariablesResolver, theme } from "./theme";
import { ToastHost } from "./components/ui/toasts";

const queryClient = new QueryClient({
  defaultOptions: {
    queries: { staleTime: 15_000, refetchOnWindowFocus: false, retry: 1 },
  },
});

/** DESIGN.md §2: persistence key shared with the template head script and
 *  login/error pages (`xwing-color-scheme`, values auto | light | dark). */
export const COLOR_SCHEME_STORAGE_KEY = "xwing-color-scheme";

const colorSchemeManager = localStorageColorSchemeManager({
  key: COLOR_SCHEME_STORAGE_KEY,
});

const META_THEME_COLOR = { dark: "#0b0d13", light: "#f8f9fb" } as const;

/** Keep the browser chrome colour and pre-paint canvas in step with the
 *  resolved Mantine scheme, so theme changes and document swaps never flash. */
function ThemeColorSync(): null {
  const scheme = useComputedColorScheme("light");
  useEffect(() => {
    const root = document.documentElement;
    root.style.colorScheme = scheme;
    root.style.backgroundColor = META_THEME_COLOR[scheme];
    document
      .querySelector('meta[name="theme-color"]')
      ?.setAttribute("content", META_THEME_COLOR[scheme]);
  }, [scheme]);
  return null;
}

export function AppProviders({ children }: { children: ReactNode }): ReactNode {
  return (
    <QueryClientProvider client={queryClient}>
      <MantineProvider
        theme={theme}
        defaultColorScheme="auto"
        colorSchemeManager={colorSchemeManager}
        cssVariablesResolver={cssVariablesResolver}
        getStyleNonce={() => document.body.dataset.cspStyleNonce ?? ""}
      >
        <ModalsProvider>
          <LazyMotion features={domAnimation} strict>
            <MotionConfig reducedMotion="user" transition={{ duration: 0.16, ease: "easeOut" }}>
              <ThemeColorSync />
              {children}
              <ToastHost />
            </MotionConfig>
          </LazyMotion>
        </ModalsProvider>
      </MantineProvider>
    </QueryClientProvider>
  );
}
