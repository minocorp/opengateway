import type { ProviderCapacity } from "@/api/types";
import { QuotaChart, windowColors } from "@/charts/quota-chart";
import { ProviderIcon } from "@/components/provider-icon";
import { Badge } from "@/components/ui/badge";
import { timeLabels } from "@/lib/axis";
import { clock, dayClock, percent, resetTime } from "@/lib/format";

export function CapacityCard({ pool, from, now }: { pool: ProviderCapacity; from: number; now: number }) {
  const colors = windowColors(pool.windows.length);
  const short = now - from <= 2 * 86_400;
  return (
    <section className="flex h-full min-w-0 flex-col gap-3.5 rounded-xl border bg-background p-4 shadow-xs">
      <div className="flex min-h-[22px] flex-wrap items-center gap-x-2 gap-y-1">
        <h3 className="flex items-center gap-2 font-semibold">
          <ProviderIcon provider={pool.provider} />
          {pool.title}
        </h3>
        <span className="text-xs text-muted-foreground">
          {pool.accounts} {pool.accounts === 1 ? "account" : "accounts"}
        </span>
        <span className="ml-auto flex gap-1">
          {pool.signed_out ? <Badge tone="bad">{pool.signed_out} signed out</Badge> : null}
          {pool.limited ? <Badge tone="warn">{pool.limited} limited</Badge> : null}
        </span>
      </div>
      <div className="grid gap-3" style={{ gridTemplateColumns: `repeat(${Math.max(2, pool.windows.length)}, minmax(0, 1fr))` }}>
        {pool.windows.map((line, index) => (
          <div key={line.key} className="flex min-w-0 flex-col gap-[3px]">
            <span className="flex items-center gap-1.5 text-xs text-subtle-foreground">
              <span className="size-2 shrink-0 rounded-full" style={{ background: colors[index] }} />
              <span className="truncate">{line.label}</span>
            </span>
            <span className="text-2xl leading-[1.15] font-semibold tracking-[-0.02em]">{percent(line.used)}</span>
            <span className="h-4 text-[11px] text-muted-foreground tabular-nums">
              {line.reset_at ? resetTime(line.reset_at, now) : ""}
            </span>
          </div>
        ))}
      </div>
      <QuotaChart
        lines={pool.windows}
        from={from}
        to={now}
        height={92}
        xLabels={timeLabels(from, now, 3, now)}
        when={(ts) => (short ? clock(ts) : dayClock(ts))}
      />
    </section>
  );
}
