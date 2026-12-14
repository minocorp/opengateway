import type { ReactNode } from "react";

import { cn } from "@/lib/utils";

export function Section({
  title,
  actions,
  children,
  className,
}: {
  title: string;
  actions?: ReactNode;
  children: ReactNode;
  className?: string;
}) {
  return (
    <section className={cn("flex flex-col gap-3", className)}>
      <div className="flex min-h-8 items-center gap-2">
        <h2 className="text-[15px] font-semibold">{title}</h2>
        {actions ? <div className="ml-auto flex items-center gap-2">{actions}</div> : null}
      </div>
      {children}
    </section>
  );
}

export function Panel({ title, actions, children, className }: { title?: ReactNode; actions?: ReactNode; children: ReactNode; className?: string }) {
  return (
    <section className={cn("flex min-w-0 flex-col gap-3.5 rounded-xl border bg-background p-3.5 shadow-xs md:p-[18px]", className)}>
      {title || actions ? (
        <div className="flex items-center gap-3">
          {title ? <h3 className="text-sm font-semibold">{title}</h3> : null}
          {actions ? <div className="ml-auto flex items-center gap-2">{actions}</div> : null}
        </div>
      ) : null}
      {children}
    </section>
  );
}
