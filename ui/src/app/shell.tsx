import { Outlet } from "@tanstack/react-router";
import { useEffect, useMemo, useState } from "react";

import { ShellContext } from "@/components/page";
import { Sheet, SheetContent, SheetTitle } from "@/components/ui/sheet";
import { cn } from "@/lib/utils";

import { CommandMenu } from "./command-menu";
import { Brand, Sidebar } from "./sidebar";

const COLLAPSED = "opengateway.sidebar";

export function Shell() {
  const [collapsed, setCollapsed] = useState(() => localStorage.getItem(COLLAPSED) === "1");
  const [navOpen, setNavOpen] = useState(false);
  const [searchOpen, setSearchOpen] = useState(false);

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key.toLowerCase() === "k" && (event.metaKey || event.ctrlKey)) {
        event.preventDefault();
        setSearchOpen((open) => !open);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);

  const controls = useMemo(
    () => ({
      toggleSidebar: () =>
        setCollapsed((value) => {
          localStorage.setItem(COLLAPSED, value ? "0" : "1");
          return !value;
        }),
      openNavigation: () => setNavOpen(true),
    }),
    [],
  );

  return (
    <ShellContext.Provider value={controls}>
      <div className="flex min-h-dvh">
        <aside
          className={cn(
            "sticky top-0 hidden h-dvh shrink-0 overflow-hidden transition-[width] duration-200 md:block",
            collapsed ? "w-0" : "w-[236px]",
          )}
        >
          <div className="h-full w-[236px]">
            <Sidebar onSearch={() => setSearchOpen(true)} />
          </div>
        </aside>
        <main
          className={cn(
            "flex min-w-0 flex-1 flex-col bg-background md:my-2 md:mr-2 md:rounded-xl md:border md:shadow-xs",
            collapsed && "md:ml-2",
          )}
        >
          <Outlet />
        </main>
      </div>
      <Sheet open={navOpen} onOpenChange={setNavOpen}>
        <SheetContent side="left" className="pt-[env(safe-area-inset-top)]">
          <SheetTitle className="sr-only">Navigation</SheetTitle>
          <div className="px-3 pt-2">
            <Brand />
          </div>
          <div className="flex-1">
            <Sidebar touch onNavigate={() => setNavOpen(false)} onSearch={() => setSearchOpen(true)} />
          </div>
        </SheetContent>
      </Sheet>
      <CommandMenu open={searchOpen} onOpenChange={setSearchOpen} />
    </ShellContext.Provider>
  );
}
