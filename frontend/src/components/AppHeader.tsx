import { useEffect, useRef, useState, type ReactNode } from "react";
import { IconChevronDown } from "@tabler/icons-react";
import { Logo } from "../logo";
import { ThemeToggle } from "../theme-toggle";

export type AppHeaderContext = "FILES" | "EDITOR" | "ADMIN";

export type AppHeaderUser =
  | string
  | { name: string; authenticated?: boolean };

export interface AppHeaderProps {
  /** Which surface this header fronts; shown as the quiet monospace badge. */
  context: AppHeaderContext;
  /**
   * The signed-in user, in whichever shape the page bootstrap carries: the
   * admin bootstrap's bare username string, or the `{ name, authenticated }`
   * object the file browser and editor bootstraps carry.
   */
  user?: AppHeaderUser;
  /** Overrides the authenticated flag derived from `user` when set. */
  authenticated?: boolean;
  /** Admins get the Files/Admin account menu instead of plain username text. */
  isAdmin?: boolean;
  /** Marks the matching account-menu link `aria-current="page"`; defaults to `context`. */
  currentPage?: "files" | "admin" | "editor";
  /** Controls before the brand link, e.g. the editor's Back button. */
  leftControls?: ReactNode;
  /** Centred slot, e.g. the editor's filename and save status. */
  center?: ReactNode;
  /** Page actions on the right, before the theme toggle (Download, Save, …). */
  actions?: ReactNode;
  /** Alias for `center` when a caller prefers children for the middle slot. */
  children?: ReactNode;
  /** Show the colour-theme toggle. Default `true`. */
  showThemeToggle?: boolean;
  brandHref?: string;
  onBrandClick?: React.MouseEventHandler<HTMLAnchorElement>;
  /** Click handler for the account menu's Files / Admin panel links (SPA transitions). */
  onAccountLinkClick?: React.MouseEventHandler<HTMLAnchorElement>;
  /** Submit handler for the sign-out form (logout overlay / unsaved-changes confirm). */
  onSignOut?: React.FormEventHandler<HTMLFormElement>;
  /** Ref forwarded to the sign-out form, for programmatic submission after a confirm. */
  logoutFormRef?: React.Ref<HTMLFormElement>;
}

function resolveUser(user: AppHeaderProps["user"], authenticated: boolean | undefined): {
  name: string | undefined;
  authenticated: boolean;
} {
  const name = typeof user === "string" ? user : user?.name;
  const derived =
    authenticated ??
    (typeof user === "object" && user !== undefined
      ? (user.authenticated ?? Boolean(name))
      : Boolean(name));
  return { name, authenticated: derived };
}

/**
 * The shared 56px top bar for Files, Editor, and Admin.
 *
 * Left: optional page controls, then the brand link (logo, wordmark, and the
 * monospace context badge). Centre: optional page-specific content such as the
 * editor's filename/status. Right: page actions, the colour-theme toggle, then
 * either the admin account menu (`.account-trigger` / `#account-menu`, with
 * `aria-current="page"` on the current surface), plain username text, or the
 * `anonymous` label — followed by the sign-out form when authenticated.
 */
export function AppHeader(props: AppHeaderProps): React.JSX.Element {
  const {
    context,
    user,
    authenticated,
    isAdmin = false,
    leftControls,
    center,
    actions,
    children,
    showThemeToggle = true,
    brandHref = "/",
    onBrandClick,
    onAccountLinkClick,
    onSignOut,
    logoutFormRef,
  } = props;
  const currentPage =
    props.currentPage ?? (context === "FILES" ? "files" : context === "ADMIN" ? "admin" : "editor");
  const { name: userName, authenticated: isAuthenticated } = resolveUser(user, authenticated);
  const centerContent = center ?? children;
  const [accountOpen, setAccountOpen] = useState(false);
  const accountRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!accountOpen) return;
    const onPointerDown = (event: PointerEvent): void => {
      if (!accountRef.current?.contains(event.target as Node)) setAccountOpen(false);
    };
    const onKeyDown = (event: KeyboardEvent): void => {
      if (event.key !== "Escape") return;
      // A modal on screen owns Escape; the menu can be open behind one
      // (opened by keyboard, then a dialog launched from the page), and
      // closing it here would strand focus on the trigger outside the modal.
      if (document.querySelector("[aria-modal='true']")) return;
      event.preventDefault();
      setAccountOpen(false);
      accountRef.current?.querySelector<HTMLElement>(".account-trigger")?.focus();
    };
    document.addEventListener("pointerdown", onPointerDown);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("pointerdown", onPointerDown);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [accountOpen]);

  const showAccountMenu = isAdmin && isAuthenticated && context !== "EDITOR";

  return (
    <header className="app-header">
      <div className="app-header-left">
        {leftControls}
        <a
          className="brand"
          href={brandHref}
          aria-label={`X-wing ${context}, home`}
          {...(onBrandClick ? { onClick: onBrandClick } : {})}
        >
          <Logo />
          <span className="brand-name">X-wing</span>
          <small className="brand-context">{context}</small>
        </a>
      </div>

      {centerContent != null && centerContent !== false ? (
        <div className="app-header-center">{centerContent}</div>
      ) : null}

      <div className="app-header-right">
        {actions}
        {showThemeToggle ? <ThemeToggle /> : null}
        {isAuthenticated ? (
          <div className="account-inline">
            {showAccountMenu ? (
              <div className="account" ref={accountRef}>
                <button
                  className="account-trigger"
                  type="button"
                  aria-expanded={accountOpen}
                  aria-controls={accountOpen ? "account-menu" : undefined}
                  onClick={() => setAccountOpen((value) => !value)}
                >
                  <span>{userName}</span>
                  <IconChevronDown size={14} stroke={1.8} aria-hidden />
                </button>
                {accountOpen ? (
                  <div id="account-menu" className="account-menu" role="group" aria-label="Workspace navigation">
                    <a
                      className={`menu-item${currentPage === "files" ? " active" : ""}`}
                      href="/"
                      aria-current={currentPage === "files" ? "page" : undefined}
                      {...(onAccountLinkClick ? { onClick: onAccountLinkClick } : {})}
                    >
                      Files
                    </a>
                    <a
                      className={`menu-item${currentPage === "admin" ? " active" : ""}`}
                      href="/admin"
                      aria-current={currentPage === "admin" ? "page" : undefined}
                      {...(onAccountLinkClick ? { onClick: onAccountLinkClick } : {})}
                    >
                      Admin panel
                    </a>
                  </div>
                ) : null}
              </div>
            ) : (
              <span>{userName}</span>
            )}
            <form
              id="logout-form"
              method="post"
              action="/_auth/logout"
              {...(logoutFormRef ? { ref: logoutFormRef } : {})}
              {...(onSignOut ? { onSubmit: onSignOut } : {})}
            >
              <button className="signout-button" type="submit">
                Sign out
              </button>
            </form>
          </div>
        ) : (
          <span className="anonymous-label">anonymous</span>
        )}
      </div>
    </header>
  );
}

export default AppHeader;
