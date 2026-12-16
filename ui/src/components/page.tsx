import { MenuIcon, PanelLeftIcon } from "lucide-react";
import { createContext, type ReactNode, type RefObject, useContext } from "react";

import { Button } from "@/components/ui/button";
import { cn } from "@/lib/utils";

export interface ShellControls {
  toggleSidebar: () => void;
  openNavigation: () => void;
  scroller: RefObject<HTMLElement | null>;
}

export const ShellContext = createContext<ShellControls>({
  toggleSidebar: () => undefined,
  openNavigation: () => undefined,
  scroller: { current: null },
});

export function Page({
  title,
  crumb,
  actions,
  children,
  className,
}: {
  title: ReactNode;
  crumb?: ReactNode;
  actions?: ReactNode;
  children: ReactNode;
  className?: string;
}) {
  const shell = useContext(ShellContext);
  return (
    <>
      <header className="sticky top-0 z-20 flex h-14 shrink-0 items-center gap-1 border-b bg-background/95 px-1.5 backdrop-blur md:gap-2.5 md:pr-4 md:pl-3">
        <Button variant="ghost" size="icon-touch" className="md:hidden" aria-label="Open navigation" onClick={shell.openNavigation}>
          <MenuIcon className="size-5" />
        </Button>
        <Button variant="ghost" size="icon" className="hidden md:inline-flex" aria-label="Toggle sidebar" onClick={shell.toggleSidebar}>
          <PanelLeftIcon className="size-4" />
        </Button>
        <span aria-hidden className="hidden h-4 w-px bg-border md:block" />
        <div className="flex min-w-0 items-center gap-2 md:ml-1">
          {crumb}
          <h1 className="truncate text-base font-semibold md:text-[15px]">{title}</h1>
        </div>
        {actions ? <div className="ml-auto flex shrink-0 items-center gap-1 pr-1 md:gap-2 md:pr-0">{actions}</div> : null}
      </header>
      <div className={cn("mx-auto flex w-full max-w-[1200px] flex-col gap-4 p-4 md:px-6 md:pt-5 md:pb-7", className)}>
        {children}
      </div>
    </>
  );
}
