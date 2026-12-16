import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { LogOutIcon, MoonIcon, SearchIcon, SunIcon } from "lucide-react";

import { signOut } from "@/api/actions";
import { accounts, authStatus } from "@/api/queries";
import { toggleTheme, useTheme } from "@/lib/theme";
import { cn } from "@/lib/utils";

import { NAV } from "./nav";

const SHORTCUT = /Mac|iPhone|iPad/.test(navigator.userAgent) ? "⌘K" : "Ctrl K";

export function Brand() {
  return (
    <div className="flex items-center gap-2.5 px-1.5 py-1">
      <div className="flex size-7 shrink-0 items-center justify-center rounded-lg bg-foreground text-sidebar">
        <svg viewBox="0 0 24 24" className="size-4" fill="none" stroke="currentColor" strokeWidth="2.2" strokeLinecap="round" strokeLinejoin="round">
          <path d="M4 12h6M14 12h6M10 7l4 5-4 5" />
        </svg>
      </div>
      <span className="text-sm font-semibold">OpenGateway</span>
    </div>
  );
}

export function Sidebar({ touch, onNavigate, onSearch }: { touch?: boolean; onNavigate?: () => void; onSearch: () => void }) {
  const theme = useTheme();
  const client = useQueryClient();
  const attention = useQuery({
    ...accounts(),
    select: (body) => body.accounts.filter((account) => account.state.tone === "bad" || account.state.tone === "warn").length,
  }).data;
  const row = cn("flex items-center gap-2.5 rounded-[7px] px-2 text-subtle-foreground outline-none focus-visible:ring-[3px] focus-visible:ring-ring/50 hover:bg-sidebar-accent hover:text-foreground", touch ? "h-11" : "h-8");
  const icon = touch ? "size-[18px]" : "size-4";
  const logout = async () => {
    await signOut().catch(() => undefined);
    client.clear();
    await client.fetchQuery(authStatus());
  };
  return (
    <div className="flex h-full flex-col gap-3.5 px-2 py-2.5">
      {touch ? null : (
        <>
          <Brand />
          <button
            type="button"
            onClick={onSearch}
            className="flex h-8 items-center gap-2 rounded-md border bg-background px-2 text-muted-foreground shadow-xs outline-none hover:text-foreground focus-visible:ring-[3px] focus-visible:ring-ring/50"
          >
            <SearchIcon className="size-3.5" />
            Search
            <kbd className="ml-auto font-sans text-[11px]">{SHORTCUT}</kbd>
          </button>
        </>
      )}
      <nav aria-label="Main" className="flex flex-col gap-0.5">
        {NAV.map((section, index) => (
          <div key={section.group} className="flex flex-col gap-0.5">
            <span className={cn("px-2 pb-1 text-xs font-medium text-muted-foreground", index ? "pt-3.5" : "pt-0.5")}>{section.group}</span>
            {section.items.map((item) => (
              <Link
                key={item.to}
                to={item.to}
                onClick={onNavigate}
                activeOptions={{ exact: item.to === "/", includeSearch: false }}
                className={row}
                activeProps={{ className: "bg-sidebar-accent font-medium text-foreground", "aria-current": "page" }}
              >
                <item.icon className={icon} />
                {item.label}
                {item.to === "/accounts" && attention ? (
                  <span className="ml-auto inline-flex h-5 min-w-5 items-center justify-center rounded-full bg-warn-soft px-1.5 text-[11px] font-semibold text-warn">
                    {attention}
                  </span>
                ) : null}
              </Link>
            ))}
          </div>
        ))}
      </nav>
      <div className="mt-auto flex flex-col gap-0.5">
        <button type="button" onClick={toggleTheme} className={row}>
          {theme === "dark" ? <SunIcon className={icon} /> : <MoonIcon className={icon} />}
          {theme === "dark" ? "Light mode" : "Dark mode"}
        </button>
        <button type="button" onClick={() => void logout()} className={row}>
          <LogOutIcon className={icon} />
          Sign out
        </button>
      </div>
    </div>
  );
}
