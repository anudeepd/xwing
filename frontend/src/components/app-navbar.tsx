import { ActionIcon, Avatar, Tooltip, VisuallyHidden } from "@mantine/core";
import {
  IconFolder,
  IconLogout,
  IconSettings,
  IconTransfer,
  IconX,
} from "@tabler/icons-react";
import type { MouseEvent as ReactMouseEvent } from "react";
import { Logo } from "../logo";
import { formatBytes } from "../format";
import { ActiveIndicator, AnimatedProgress } from "./ui";
import type { XwingStorage } from "../types";

export type NavTarget = "files" | "transfers" | "admin";

export interface AppNavbarProps {
  userName: string;
  authenticated: boolean;
  isAdmin: boolean;
  active: "files" | "admin";
  storage?: XwingStorage | undefined;
  transfersCount?: number;
  onNavigate: (target: NavTarget, event: ReactMouseEvent<HTMLElement>) => void;
  onSignOut: () => void;
  onClose?: () => void;
}

const HREF: Record<NavTarget, string> = {
  files: "/",
  transfers: "/?transfers=1",
  admin: "/admin",
};

function NavRow({
  label,
  target,
  active,
  icon,
  count,
  onNavigate,
}: {
  label: string;
  target: NavTarget;
  active?: boolean;
  icon: React.ReactNode;
  count?: number;
  onNavigate: AppNavbarProps["onNavigate"];
}): React.JSX.Element {
  const content = (
    <>
      {active ? (
        <ActiveIndicator
          style={{
            position: "absolute",
            left: 0,
            top: 9,
            bottom: 9,
            width: 2,
            borderRadius: 2,
            background: "var(--xw-accent)",
          }}
        />
      ) : null}
      <span className="xw-nav-icon" aria-hidden="true">
        {icon}
      </span>
      <span className="xw-nav-label">{label}</span>
      {count && count > 0 ? (
        <span className="xw-nav-badge xw-numeric">{count}</span>
      ) : null}
    </>
  );

  return (
    <a
      className="xw-nav-item"
      href={HREF[target]}
      aria-current={active ? "page" : undefined}
      data-nav={target}
      onClick={(event) => onNavigate(target, event)}
    >
      {content}
    </a>
  );
}

/**
 * Shared left AppShell.Navbar for the file browser and admin console (220px on
 * desktop, slide-over Drawer below 1024px). Matches DESIGN.md §8: brand,
 * Files / Transfers / Admin, storage progress, and the account / Sign out
 * footer.
 */
export function AppNavbar({
  userName,
  authenticated,
  isAdmin,
  active,
  storage,
  transfersCount = 0,
  onNavigate,
  onSignOut,
  onClose,
}: AppNavbarProps): React.JSX.Element {
  const used = storage?.bytes ?? 0;
  const capacity = storage?.capacityBytes ?? 0;
  const percent = capacity > 0 ? (used / capacity) * 100 : 0;
  const showStorage = storage !== undefined && (capacity > 0 || used > 0);
  const initial = (userName || "?").slice(0, 1).toUpperCase();

  return (
    <nav className="xw-navbar" aria-label="Primary">
      <div className="xw-navbar-top">
        <div className="xw-brand-row">
          <Logo />
          <span className="xw-brand-name">X-wing</span>
          {onClose ? (
            <ActionIcon
              variant="subtle"
              color="gray"
              size={32}
              aria-label="Close navigation"
              onClick={onClose}
              ml="auto"
            >
              <IconX size={16} aria-hidden />
            </ActionIcon>
          ) : null}
        </div>

        <div className="xw-nav-list">
          <NavRow
            label="Files"
            target="files"
            active={active === "files"}
            icon={<IconFolder size={16} stroke={1.6} />}
            onNavigate={onNavigate}
          />
          <NavRow
            label="Transfers"
            target="transfers"
            active={false}
            icon={<IconTransfer size={16} stroke={1.6} />}
            count={transfersCount}
            onNavigate={onNavigate}
          />
          {isAdmin ? (
            <NavRow
              label="Admin"
              target="admin"
              active={active === "admin"}
              icon={<IconSettings size={16} stroke={1.6} />}
              onNavigate={onNavigate}
            />
          ) : null}
        </div>
      </div>

      <div className="xw-navbar-bottom">
        {showStorage ? (
          <div className="xw-storage">
            <div className="xw-storage-row">
              <span>Storage</span>
              <span className="xw-numeric xw-storage-value">
                {capacity > 0
                  ? `${formatBytes(used)} / ${formatBytes(capacity)}`
                  : formatBytes(used)}
              </span>
            </div>
            {capacity > 0 ? (
              <AnimatedProgress
                value={percent}
                label={`Storage ${Math.round(percent)}% used`}
                height={5}
              />
            ) : null}
          </div>
        ) : null}

        <div className="xw-nav-footer">
          <div className="xw-nav-user" title={userName || "anonymous"}>
            <Avatar size={26} radius="xl" color="gray" variant="light" aria-hidden="true">
              {initial}
            </Avatar>
            <span className="xw-nav-username">{userName || "anonymous"}</span>
          </div>
          {authenticated ? (
            <Tooltip
              label="Sign out of X-wing"
              position="top"
              withArrow
              openDelay={400}
              closeDelay={100}
            >
              <ActionIcon
                variant="subtle"
                color="gray"
                size={30}
                aria-label="Sign out"
                onClick={onSignOut}
              >
                <IconLogout size={15} stroke={1.6} aria-hidden />
                <VisuallyHidden>Sign out</VisuallyHidden>
              </ActionIcon>
            </Tooltip>
          ) : null}
        </div>
      </div>
    </nav>
  );
}
