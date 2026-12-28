import { useQuery } from "@tanstack/react-query";
import { useNavigate, useSearch } from "@tanstack/react-router";
import { ChartLineIcon } from "lucide-react";
import { useMemo, useState } from "react";

import { errorMessage } from "@/api/client";
import { traffic } from "@/api/queries";
import type { GroupBy, TrafficBody } from "@/api/types";
import { Legend, TipRow, TipTitle } from "@/charts/frame";
import { Heatmap } from "@/charts/heatmap";
import { LineChart } from "@/charts/line-chart";
import { StackedBars } from "@/charts/stacked-bars";
import { Empty, ErrorState } from "@/components/empty";
import { Page } from "@/components/page";
import { PeriodTabs } from "@/components/period-tabs";
import { SearchInput } from "@/components/search-input";
import { Panel, Section } from "@/components/section";
import { StatCard, StatGrid } from "@/components/stat-card";
import { Select } from "@/components/ui/select";
import { Skeleton } from "@/components/ui/skeleton";
import { timeLabels } from "@/lib/axis";
import { axisSeconds, clock, compact, count, day, percent, seconds, usd } from "@/lib/format";
import { useMobile } from "@/lib/use-mobile";

import { Breakdown } from "./breakdown";

const GROUP_OPTIONS: { value: GroupBy; label: string }[] = [
  { value: "model", label: "Model" },
  { value: "account", label: "Account" },
  { value: "key", label: "Key" },
  { value: "outcome", label: "Outcome" },
];

const SERIES = ["var(--series-1)", "var(--series-2)", "var(--series-3)", "var(--series-4)", "var(--series-5)"];

export function groupColors(groups: string[]): string[] {
  return groups.map((group, index) => (group === "Other" ? "var(--series-6)" : (SERIES[index] ?? "var(--series-6)")));
}

export function TrafficPage() {
  const { range = "7d", by = "model" } = useSearch({ from: "/traffic" });
  const navigate = useNavigate({ from: "/traffic" });
  const query = useQuery(traffic(range, by));
  const body = query.data;
  const groupSelect = (
    <Select
      label="Group by"
      value={by}
      options={GROUP_OPTIONS}
      onChange={(next) => void navigate({ search: (prev) => ({ ...prev, by: next }), replace: true })}
      className="h-11 w-full md:h-8 md:w-auto"
    />
  );
  const period = (fill: boolean) => (
    <PeriodTabs
      value={range}
      fill={fill}
      onChange={(next) => void navigate({ search: (prev) => ({ ...prev, range: next }), replace: true })}
      className={fill ? "md:hidden" : "hidden md:flex"}
    />
  );
  return (
    <Page
      title="Traffic"
      actions={
        <div className="hidden items-center gap-2 md:flex">
          {period(false)}
          {groupSelect}
        </div>
      }
    >
      <div className="flex flex-col gap-2.5 md:hidden">
        {period(true)}
        {groupSelect}
      </div>
      {query.isError && !body ? (
        <ErrorState message={errorMessage(query.error, "Could not load traffic")} onRetry={() => void query.refetch()} />
      ) : !body ? (
        <Skeleton className="h-[420px] rounded-xl" />
      ) : body.empty ? (
        <Empty icon={ChartLineIcon} title="No requests in this period" />
      ) : (
        <TrafficBodyView body={body} />
      )}
    </Page>
  );
}

function TrafficBodyView({ body }: { body: TrafficBody }) {
  const mobile = useMobile();
  const [filter, setFilter] = useState("");
  const colors = groupColors(body.groups);
  const first = body.buckets[0];
  const last = body.buckets[body.buckets.length - 1];
  const labels = first && last ? timeLabels(first.start, Math.min(last.end, body.now), mobile ? 3 : 5, body.now) : [];
  const short = body.bucket_secs < 86_400;
  const when = (index: number) => {
    const bucket = body.buckets[index];
    if (!bucket) return "";
    return short ? `${day(bucket.start)} ${clock(bucket.start)}–${clock(bucket.end)}` : day(bucket.start);
  };
  const rows = useMemo(() => {
    const needle = filter.trim().toLowerCase();
    return needle ? body.breakdown.filter((row) => row.name.toLowerCase().includes(needle)) : body.breakdown;
  }, [body.breakdown, filter]);
  const tokens = body.totals.uncached + body.totals.cache_read + body.totals.cache_write + body.totals.output;
  const groupName = GROUP_OPTIONS.find((option) => option.value === body.by)?.label ?? "Model";
  return (
    <>
      <StatGrid>
        <StatCard label="Requests" value={count(body.totals.requests)} />
        <StatCard label="Tokens" value={compact(tokens)} />
        <StatCard
          label="API spend"
          value={usd(body.totals.cost_usd)}
          delta={body.totals.estimated_value_usd > 0 ? `~${usd(body.totals.estimated_value_usd)} sub` : undefined}
        />
        <StatCard label="Latency p50" value={seconds(body.totals.p50_ms)} />
        <StatCard label="TTFT p50" value={seconds(body.totals.ttft_p50_ms)} />
        <StatCard
          label="Error rate"
          value={percent(body.totals.requests ? body.totals.errors / body.totals.requests : null, 1)}
        />
      </StatGrid>
      <Panel title="Requests">
        <StackedBars
          label="Requests over the selected period"
          height={mobile ? 150 : 220}
          format={compact}
          xLabels={labels}
          layers={body.groups.map((group, index) => ({
            key: group,
            color: colors[index] ?? "",
            values: body.buckets.map((bucket) => bucket.requests_by_group[index] ?? 0),
          }))}
          tip={(index) => (
            <>
              <TipTitle>{when(index)}</TipTitle>
              {body.groups.map((group, i) => (
                <TipRow key={group} color={colors[i] ?? ""} label={group} value={count(body.buckets[index]?.requests_by_group[i] ?? 0)} />
              ))}
            </>
          )}
        />
        <Legend columns items={body.groups.map((group, index) => ({ color: colors[index] ?? "", label: group }))} />
      </Panel>
      <div className="grid gap-3 md:grid-cols-[repeat(auto-fit,minmax(380px,1fr))] md:gap-4">
        <Panel title="Latency">
          <LineChart
            label="Latency percentiles"
            height={mobile ? 120 : 160}
            format={axisSeconds}
            xLabels={first && last ? timeLabels(first.start, Math.min(last.end, body.now), 3, body.now) : []}
            series={[
              { key: "p95", color: "var(--series-2)", values: body.buckets.map((bucket) => bucket.p95_ms) },
              { key: "p50", color: "var(--series-1)", values: body.buckets.map((bucket) => bucket.p50_ms) },
            ]}
            tip={(index) => (
              <>
                <TipTitle>{when(index)}</TipTitle>
                <TipRow color="var(--series-1)" label="p50" value={seconds(body.buckets[index]?.p50_ms)} />
                <TipRow color="var(--series-2)" label="p95" value={seconds(body.buckets[index]?.p95_ms)} />
              </>
            )}
          />
          <Legend
            items={[
              { color: "var(--series-1)", label: "p50" },
              { color: "var(--series-2)", label: "p95" },
            ]}
          />
        </Panel>
        <Panel title="Time of week">
          <Heatmap grid={body.heatmap} />
        </Panel>
      </div>
      <Section title={`By ${groupName.toLowerCase()}`} actions={<SearchInput value={filter} onChange={setFilter} placeholder={`Filter ${groupName.toLowerCase()}s`} className="hidden md:flex" />} className="mt-2">
        <SearchInput value={filter} onChange={setFilter} placeholder={`Filter ${groupName.toLowerCase()}s`} className="md:hidden" />
        <Breakdown rows={rows} name={groupName} />
      </Section>
    </>
  );
}
