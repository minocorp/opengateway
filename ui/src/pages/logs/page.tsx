import { useQuery } from "@tanstack/react-query";
import { useNavigate, useSearch } from "@tanstack/react-router";
import { useVirtualizer } from "@tanstack/react-virtual";
import { TextIcon } from "lucide-react";
import { useContext, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";

import { type LogFilters, useLogStream } from "@/api/log-stream";
import { accounts, keys, models } from "@/api/queries";
import type { LogItem } from "@/api/types";
import { Empty, ErrorState } from "@/components/empty";
import { Facet } from "@/components/facet";
import { Page, ShellContext } from "@/components/page";
import { SearchInput } from "@/components/search-input";
import { Dot, HttpStatus } from "@/components/status";
import { Skeleton } from "@/components/ui/skeleton";
import { Th } from "@/components/ui/table";
import { logTime, seconds, tokens, usd } from "@/lib/format";
import { useMobile } from "@/lib/use-mobile";
import { cn } from "@/lib/utils";

import { RequestSheet } from "./request-sheet";

const STATUS = [
  { value: "error", label: "Errors" },
  { value: "limit", label: "Usage limits" },
];

function totalTokens(item: LogItem): number | null {
  if (item.input === null && item.output === null) return null;
  return (item.input ?? 0) + (item.cache_read ?? 0) + (item.cache_write ?? 0) + (item.output ?? 0);
}

export function LogsPage() {
  const search = useSearch({ from: "/logs" });
  const navigate = useNavigate({ from: "/logs" });
  const mobile = useMobile();
  const [live, setLive] = useState(true);
  const filters: LogFilters = useMemo(
    () => ({ q: search.q, outcome: search.outcome, account: search.account, model: search.model, key: search.key }),
    [search.q, search.outcome, search.account, search.model, search.key],
  );
  const stream = useLogStream(filters, live);
  const accountNames = useQuery({ ...accounts(), select: (body) => body.accounts.map((a) => ({ value: a.name, label: a.name })) }).data ?? [];
  const modelNames = useQuery({ ...models(), select: (body) => body.rows.map((m) => ({ value: m.id, label: m.id })) }).data ?? [];
  const keyNames = useQuery({ ...keys(), select: (body) => body.rows.map((k) => ({ value: k.name, label: k.name })) }).data ?? [];
  const set = (patch: Partial<typeof search>) => void navigate({ search: (prev) => ({ ...prev, ...patch }), replace: true });
  const now = Math.floor(Date.now() / 1000);

  const { scroller } = useContext(ShellContext);
  const list = useRef<HTMLElement | null>(null);
  const setList = (node: HTMLElement | null) => {
    list.current = node;
  };
  const [margin, setMargin] = useState(0);
  useLayoutEffect(() => setMargin(list.current?.offsetTop ?? 0));
  const virtualizer = useVirtualizer({
    count: stream.rows.length,
    getScrollElement: () => scroller.current,
    estimateSize: () => (mobile ? 65 : 46),
    overscan: 12,
    scrollMargin: margin,
  });
  const items = virtualizer.getVirtualItems();
  const lastIndex = items[items.length - 1]?.index ?? 0;
  useEffect(() => {
    if (stream.hasMore && lastIndex >= stream.rows.length - 20) stream.loadMore();
  }, [lastIndex, stream]);
  const before = (items[0]?.start ?? margin) - margin;
  const after = virtualizer.getTotalSize() - ((items[items.length - 1]?.end ?? margin) - margin);
  const open = (id: number) => set({ request: id });

  const liveButton = (
    <button
      type="button"
      aria-pressed={live}
      onClick={() => setLive((value) => !value)}
      className="inline-flex h-9 items-center gap-2 rounded-full border bg-background px-3 font-medium shadow-xs md:h-8 md:rounded-md"
    >
      <Dot className={cn("size-[7px]", live ? "bg-ok" : "bg-muted-foreground")} />
      {live ? "Live" : "Paused"}
    </button>
  );

  return (
    <Page title="Logs" actions={liveButton} className="gap-0 p-0 md:gap-4 md:px-6 md:pt-5">
      <div className="flex flex-col gap-2.5 border-b p-4 md:flex-row md:flex-wrap md:items-center md:gap-2 md:border-0 md:p-0">
        <SearchInput value={search.q ?? ""} onChange={(q) => set({ q: q || undefined })} placeholder="Filter" />
        <div className="-mx-4 flex gap-2 overflow-x-auto px-4 [scrollbar-width:none] md:mx-0 md:px-0">
          <Facet label="Status" value={search.outcome} options={STATUS} onChange={(value) => set({ outcome: value as typeof search.outcome })} />
          <Facet label="Account" value={search.account} options={accountNames} onChange={(account) => set({ account })} />
          <Facet label="Model" value={search.model} options={modelNames} onChange={(model) => set({ model })} />
          <Facet label="Key" value={search.key} options={keyNames} onChange={(key) => set({ key })} />
        </div>
      </div>
      {stream.error && !stream.rows.length ? (
        <div className="p-4 md:p-0">
          <ErrorState message={stream.error} />
        </div>
      ) : stream.loading ? (
        <div className="flex flex-col gap-2 p-4 md:p-0">
          {Array.from({ length: 8 }, (_, index) => (
            <Skeleton key={index} className="h-10" />
          ))}
        </div>
      ) : !stream.rows.length ? (
        <Empty icon={TextIcon} title="No requests" />
      ) : mobile ? (
        <ul ref={setList} style={{ paddingTop: before, paddingBottom: after }}>
          {items.map((virtual) => {
            const row = stream.rows[virtual.index];
            if (!row) return null;
            return (
              <li key={row.id} data-index={virtual.index} ref={virtualizer.measureElement} className="border-b">
                <button type="button" onClick={() => open(row.id)} className="flex w-full flex-col gap-1 px-4 py-3 text-left active:bg-muted">
                  <span className="flex w-full items-center gap-2">
                    <span className="min-w-0 truncate font-medium">{row.model}</span>
                    <span className="ml-auto">
                      <HttpStatus status={row.status} tone={row.tone} />
                    </span>
                  </span>
                  <span className="flex w-full items-center gap-2 text-xs text-subtle-foreground">
                    <span className="truncate">{row.account ?? "—"}</span>
                    <span className="truncate text-muted-foreground">{row.key}</span>
                    <span className="ml-auto shrink-0 font-mono text-muted-foreground">{logTime(row.ts, now)}</span>
                  </span>
                </button>
              </li>
            );
          })}
        </ul>
      ) : (
        <div ref={setList} className="overflow-x-auto rounded-xl border bg-background">
          <table className="w-full min-w-[760px] table-fixed border-separate border-spacing-0">
            <thead>
              <tr>
                <Th className="w-[10%]">Time</Th>
                <Th className="w-[23%]">Model</Th>
                <Th className="w-[16%]">Account</Th>
                <Th className="w-[12%]">Key</Th>
                <Th align="right" className="w-[10%]">Tokens</Th>
                <Th align="right" className="w-[9%]">Cost</Th>
                <Th align="right" className="w-[10%]">Latency</Th>
                <Th align="right" className="w-[10%]">Status</Th>
              </tr>
            </thead>
            <tbody>
              {before ? (
                <tr aria-hidden>
                  <td colSpan={8} style={{ height: before }} />
                </tr>
              ) : null}
              {items.map((virtual) => {
                const row = stream.rows[virtual.index];
                if (!row) return null;
                const selected = row.id === search.request;
                const costLabel =
                  row.cost_usd && row.cost_usd > 0
                    ? usd(row.cost_usd)
                    : row.estimated_value_usd && row.estimated_value_usd > 0
                      ? `~${usd(row.estimated_value_usd)}`
                      : "—";
                return (
                  <tr
                    key={row.id}
                    data-index={virtual.index}
                    ref={virtualizer.measureElement}
                    tabIndex={0}
                    aria-selected={selected}
                    onClick={() => open(row.id)}
                    onKeyDown={(event) => {
                      if (event.key === "Enter") open(row.id);
                    }}
                    className={cn(
                      "cursor-pointer outline-none [&>td]:h-[46px] [&>td]:truncate [&>td]:border-b [&>td]:px-3.5 hover:[&>td]:bg-muted/60 focus-visible:[&>td]:bg-muted",
                      selected && "[&>td]:bg-muted",
                    )}
                  >
                    <td className="font-mono text-xs text-muted-foreground">{logTime(row.ts, now)}</td>
                    <td className="font-medium">
                      {row.requested_model && row.requested_model !== row.model ? (
                        <span title={`Requested ${row.requested_model}`}>
                          <span className="text-muted-foreground">{row.requested_model} → </span>
                          {row.model}
                        </span>
                      ) : (
                        row.model
                      )}
                      {row.cache_status === "HIT" ? (
                        <span className="ml-1.5 rounded bg-muted px-1.5 py-0.5 font-mono text-[10px] font-medium text-ok">HIT</span>
                      ) : null}
                    </td>
                    <td>{row.account ?? "—"}</td>
                    <td className="text-subtle-foreground">{row.key ?? "—"}</td>
                    <td className="text-right">{tokens(totalTokens(row))}</td>
                    <td className="text-right text-subtle-foreground">{costLabel}</td>
                    <td className="text-right text-subtle-foreground">{seconds(row.duration_ms)}</td>
                    <td className="text-right">
                      <HttpStatus status={row.status} tone={row.tone} />
                    </td>
                  </tr>
                );
              })}
              {after ? (
                <tr aria-hidden>
                  <td colSpan={8} style={{ height: after }} />
                </tr>
              ) : null}
            </tbody>
          </table>
        </div>
      )}
      <RequestSheet id={search.request} onClose={() => set({ request: undefined })} onSelect={open} />
    </Page>
  );
}
