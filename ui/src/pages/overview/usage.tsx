import type { Kpis, OverviewBody } from "@/api/types";
import { Legend, TipRow, TipTitle } from "@/charts/frame";
import { StackedArea } from "@/charts/stacked-area";
import { Panel } from "@/components/section";
import { StatCard, StatGrid, type Trend } from "@/components/stat-card";
import { Table, TableFrame, Td, Th, Tr } from "@/components/ui/table";
import { timeLabels } from "@/lib/axis";
import { clock, compact, count, day, percent, seconds, usd } from "@/lib/format";
import { useMobile } from "@/lib/use-mobile";

const TOKEN_LAYERS = [
  { key: "cache_read", label: "Cache read", color: "var(--token-1)" },
  { key: "uncached", label: "Uncached input", color: "var(--token-2)" },
  { key: "cache_write", label: "Cache write", color: "var(--token-3)" },
  { key: "output", label: "Output", color: "var(--token-4)" },
] as const;

function change(current: number, previous: number): string | null {
  if (!previous) return null;
  const ratio = (current - previous) / previous;
  return `${ratio >= 0 ? "+" : "−"}${Math.abs(ratio * 100).toFixed(1)}%`;
}

function points(current: number | null, previous: number | null, higherIsBetter: boolean): { delta: string | null; trend: Trend } {
  if (current === null || previous === null) return { delta: null, trend: "neutral" };
  const diff = (current - previous) * 100;
  const text = `${diff >= 0 ? "+" : "−"}${Math.abs(diff).toFixed(1)} pt`;
  if (Math.abs(diff) < 0.05) return { delta: "0.0 pt", trend: "neutral" };
  const better = diff > 0 === higherIsBetter;
  return { delta: text, trend: better ? "good" : higherIsBetter ? "warn" : "bad" };
}

export function UsageStats({ current, previous }: { current: Kpis; previous: Kpis }) {
  const cache = points(current.cache_ratio, previous.cache_ratio, true);
  const errors = points(current.error_ratio, previous.error_ratio, false);
  const spendDelta =
    current.estimated_value_usd > 0 ? `~${usd(current.estimated_value_usd)} sub` : change(current.cost_usd, previous.cost_usd);
  return (
    <StatGrid>
      <StatCard label="Requests" value={count(current.requests)} delta={change(current.requests, previous.requests)} />
      <StatCard label="Tokens" value={compact(current.tokens)} delta={change(current.tokens, previous.tokens)} />
      <StatCard label="API spend" value={usd(current.cost_usd)} delta={spendDelta} />
      <StatCard
        label="Cache hit"
        value={percent(current.cache_ratio)}
        delta={current.cache_hits > 0 ? `${count(current.cache_hits)} exact` : cache.delta}
        trend={cache.trend}
      />
      <StatCard label="TTFT p50" value={seconds(current.ttft_p50_ms)} />
      <StatCard label="Error rate" value={percent(current.error_ratio, 1)} delta={errors.delta} trend={errors.trend} />
    </StatGrid>
  );
}

export function TokensChart({ body }: { body: OverviewBody }) {
  const mobile = useMobile();
  const buckets = body.usage.buckets;
  const first = buckets[0];
  const last = buckets[buckets.length - 1];
  const short = body.range === "24h";
  return (
    <Panel title="Tokens" className="h-full">
      <StackedArea
        label="Tokens over the selected period"
        height={mobile ? 150 : 220}
        format={compact}
        xLabels={first && last ? timeLabels(first.start, Math.min(last.end, body.now), mobile ? 3 : 5, body.now) : []}
        layers={TOKEN_LAYERS.map((layer) => ({
          key: layer.key,
          color: layer.color,
          values: buckets.map((bucket) => bucket[layer.key]),
        }))}
        tip={(index) => {
          const bucket = buckets[index];
          if (!bucket) return null;
          return (
            <>
              <TipTitle>{short ? `${clock(bucket.start)}–${clock(bucket.end)}` : day(bucket.start)}</TipTitle>
              {TOKEN_LAYERS.map((layer) => (
                <TipRow key={layer.key} color={layer.color} label={layer.label} value={compact(bucket[layer.key])} />
              ))}
            </>
          );
        }}
      />
      <Legend columns items={TOKEN_LAYERS.map((layer) => ({ color: layer.color, label: layer.label }))} />
    </Panel>
  );
}

export function TopModels({ models }: { models: OverviewBody["usage"]["models"] }) {
  return (
    <TableFrame className="h-full overflow-hidden">
      <h3 className="px-3.5 pt-[18px] pb-2 text-sm font-semibold">Top models</h3>
      {models.length ? (
        <Table>
          <thead>
            <tr>
              <Th className="w-[44%]">Model</Th>
              <Th align="right" className="hidden w-[18%] sm:table-cell">
                Requests
              </Th>
              <Th align="right" className="w-[19%]">
                Tokens
              </Th>
              <Th align="right" className="w-[19%]">
                Spend
              </Th>
            </tr>
          </thead>
          <tbody>
            {models.map((model) => (
              <Tr key={model.model}>
                <Td className="max-w-0 truncate font-medium">{model.model}</Td>
                <Td align="right" className="hidden text-subtle-foreground sm:table-cell">
                  {count(model.requests)}
                </Td>
                <Td align="right">{compact(model.tokens)}</Td>
                <Td align="right" className="text-subtle-foreground">{model.cost_usd > 0 ? usd(model.cost_usd) : "—"}</Td>
              </Tr>
            ))}
          </tbody>
        </Table>
      ) : (
        <p className="px-3.5 pb-5 text-muted-foreground">No requests</p>
      )}
    </TableFrame>
  );
}
