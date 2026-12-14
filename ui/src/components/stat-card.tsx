import type { ReactNode } from "react";

import { cn } from "@/lib/utils";

export type Trend = "neutral" | "good" | "warn" | "bad";

const trendColor: Record<Trend, string> = {
  neutral: "text-muted-foreground",
  good: "text-ok",
  warn: "text-warn",
  bad: "text-bad",
};

export function StatCard({
  label,
  value,
  delta,
  trend = "neutral",
}: {
  label: string;
  value: ReactNode;
  delta?: string | null;
  trend?: Trend;
}) {
  return (
    <div className="flex min-w-0 flex-col gap-2 rounded-xl border bg-background p-3.5 shadow-xs md:px-[18px] md:py-4">
      <span className="text-xs font-medium text-subtle-foreground">{label}</span>
      <div className="flex flex-wrap items-baseline gap-x-2 gap-y-0.5">
        <span className="text-[22px] leading-[1.1] font-semibold tracking-[-0.02em] md:text-[26px]">{value}</span>
        {delta ? <span className={cn("text-xs font-medium", trendColor[trend])}>{delta}</span> : null}
      </div>
    </div>
  );
}

export function StatGrid({ children }: { children: ReactNode }) {
  return <div className="grid grid-cols-2 gap-2 md:grid-cols-[repeat(auto-fit,minmax(180px,1fr))] md:gap-3">{children}</div>;
}
