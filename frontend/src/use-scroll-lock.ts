import { useEffect } from "react";

/**
 * Lock document scrolling while a modal is open, without injecting a
 * `<style>` element. Mantine's built-in `lockScroll` delegates to
 * react-remove-scroll, which inserts a nonce-less `<style>` element that
 * X-wing's `style-src 'self'` CSP refuses — a console violation on every
 * dialog. Setting the overflow through CSSOM instead is not subject to
 * that check, and the scrollbar gutter compensation keeps the page width
 * from jumping when the scrollbar disappears.
 *
 * One modal is ever open at a time on each surface, so no refcounting is
 * needed; nested or stacked modals would have to share this lock.
 */
export function useScrollLock(locked: boolean): void {
  useEffect(() => {
    if (!locked) return;
    const root = document.documentElement;
    const previousOverflow = root.style.overflow;
    const previousPaddingRight = root.style.paddingRight;
    const scrollbarWidth = window.innerWidth - root.clientWidth;
    root.style.overflow = "hidden";
    if (scrollbarWidth > 0) {
      root.style.paddingRight = `${scrollbarWidth}px`;
    }
    return () => {
      root.style.overflow = previousOverflow;
      root.style.paddingRight = previousPaddingRight;
    };
  }, [locked]);
}
