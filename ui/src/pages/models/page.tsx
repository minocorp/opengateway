import { useQuery } from "@tanstack/react-query";
import { Link, useNavigate, useSearch } from "@tanstack/react-router";
import { BoxIcon, RefreshCwIcon } from "lucide-react";
import { useMemo } from "react";

import { refreshModels } from "@/api/actions";
import { errorMessage } from "@/api/client";
import { models } from "@/api/queries";
import type { ModelRow, RouteInfo } from "@/api/types";
import { Empty, ErrorState } from "@/components/empty";
import { Page } from "@/components/page";
import { SearchInput } from "@/components/search-input";
import { Dot } from "@/components/status";
import { useAction } from "@/components/use-action";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Segmented } from "@/components/ui/segmented";
import { Skeleton } from "@/components/ui/skeleton";
import { Table, TableFrame, Td, Th, Tr } from "@/components/ui/table";
import { compact, count, resetTime } from "@/lib/format";

type Route = "auto" | "sub" | "api";

function routeOf(row: ModelRow, route: Route): RouteInfo {
  return route === "sub" ? row.next_sub : route === "api" ? row.next_api : row.next_auto;
}

function capabilities(row: ModelRow): string[] {
  return [
    row.decision ? "Decision" : null,
    row.image ? "Image" : null,
    row.efforts.length ? "Effort" : null,
    row.fast ? "Fast" : null,
  ].filter((value): value is string => value !== null);
}

function NextAccount({ route }: { route: RouteInfo }) {
  if (route.blocked) {
    const now = Math.floor(Date.now() / 1000);
    return (
      <span className="inline-flex items-center gap-2 text-warn">
        <Dot className="bg-warn" />
        {route.message}
        {route.reset_at ? <span className="text-muted-foreground">until {resetTime(route.reset_at, now)}</span> : null}
      </span>
    );
  }
  return (
    <span className="inline-flex min-w-0 items-center gap-2">
      <Dot className="bg-ok" />
      {route.target_id ? (
        <Link to="/accounts" search={{ account: route.target_id }} onClick={(event) => event.stopPropagation()} className="truncate hover:underline">
          {route.target}
        </Link>
      ) : (
        <span className="truncate">{route.target}</span>
      )}
    </span>
  );
}

export function ModelsPage() {
  const search = useSearch({ from: "/models" });
  const navigate = useNavigate({ from: "/models" });
  const query = useQuery(models());
  const refresh = useAction(refreshModels, { failure: "Catalog refresh failed", invalidate: [["models"], ["accounts"]] });
  const set = (patch: Partial<typeof search>) => void navigate({ search: (prev) => ({ ...prev, ...patch }), replace: true });
  const route: Route = search.route ?? "auto";
  const all = query.data?.rows ?? [];
  const providers = useMemo(() => {
    const counts = new Map<string, number>();
    for (const row of all) for (const name of row.providers) counts.set(name, (counts.get(name) ?? 0) + 1);
    return [...counts.entries()];
  }, [all]);
  const provider = providers.some(([name]) => name === search.provider) ? search.provider : undefined;
  const rows = useMemo(() => {
    const needle = search.q?.toLowerCase() ?? "";
    return all.filter((row) => (!provider || row.providers.includes(provider)) && (!needle || row.id.toLowerCase().includes(needle)));
  }, [all, provider, search.q]);

  const actions = (
    <Button variant="outline" disabled={refresh.isPending} onClick={() => refresh.mutate(undefined)} className="size-11 p-0 md:h-8 md:w-auto md:px-3">
      <RefreshCwIcon className={refresh.isPending ? "animate-spin" : undefined} />
      <span className="sr-only md:not-sr-only">Refresh catalog</span>
    </Button>
  );

  return (
    <Page title="Models" actions={actions} className="gap-0 p-0 md:gap-4 md:px-6 md:pt-5">
      {query.isError && !query.data ? (
        <div className="p-4 md:p-0">
          <ErrorState message={errorMessage(query.error, "Could not load models")} onRetry={() => void query.refetch()} />
        </div>
      ) : !query.data ? (
        <div className="p-4 md:p-0">
          <Skeleton className="h-[480px] rounded-xl" />
        </div>
      ) : !all.length ? (
        <Empty icon={BoxIcon} title="No models yet" />
      ) : (
        <>
          <div className="flex flex-col gap-2.5 border-b p-4 md:flex-row md:flex-wrap md:items-center md:gap-2 md:border-0 md:p-0">
            <SearchInput value={search.q ?? ""} onChange={(q) => set({ q: q || undefined })} placeholder="Filter models" className="md:order-2" />
            <div className="-mx-4 overflow-x-auto px-4 [scrollbar-width:none] md:order-1 md:mx-0 md:px-0">
              <Segmented
                label="Provider"
                value={provider ?? "all"}
                onChange={(value) => set({ provider: value === "all" ? undefined : value })}
                className="w-max [&>button]:h-9 md:[&>button]:h-[26px]"
                options={[
                  { value: "all", label: <Count label="All" count={all.length} /> },
                  ...providers.map(([name, total]) => ({ value: name, label: <Count label={name} count={total} /> })),
                ]}
              />
            </div>
            <Segmented
              label="Route"
              value={route}
              onChange={(value) => set({ route: value === "auto" ? undefined : value })}
              className="w-full md:order-3 md:ml-auto md:w-auto [&>button]:h-9 md:[&>button]:h-[26px] md:[&>button]:flex-none"
              options={[
                { value: "auto", label: "Auto" },
                { value: "sub", label: "Subscription" },
                { value: "api", label: "API" },
              ]}
            />
          </div>
          {!rows.length ? (
            <p className="py-10 text-center text-muted-foreground">No matches</p>
          ) : (
            <>
              <TableFrame className="hidden md:block">
                <Table className="min-w-[880px]">
                  <thead>
                    <tr>
                      <Th className="w-[24%]">Model</Th>
                      <Th className="w-[12%]">Provider</Th>
                      <Th className="w-[20%]">Next account</Th>
                      <Th align="right" className="w-[9%]">Context</Th>
                      <Th align="right" className="w-[9%]">Output</Th>
                      <Th className="w-[15%]">Capabilities</Th>
                      <Th align="right" className="w-[11%]">7d requests</Th>
                    </tr>
                  </thead>
                  <tbody>
                    {rows.map((row) => (
                      <Tr key={row.id}>
                        <Td className="max-w-0 truncate font-medium">{row.id}</Td>
                        <Td className="max-w-0 truncate text-subtle-foreground">{row.providers.join(", ")}</Td>
                        <Td className="max-w-0">
                          <NextAccount route={routeOf(row, route)} />
                        </Td>
                        <Td align="right" className="text-subtle-foreground">{row.context ? compact(row.context) : "—"}</Td>
                        <Td align="right" className="text-subtle-foreground">{row.max_output ? compact(row.max_output) : "—"}</Td>
                        <Td>
                          <span className="flex gap-1">
                            {capabilities(row).length ? capabilities(row).map((cap) => <Badge key={cap}>{cap}</Badge>) : <span className="text-muted-foreground">—</span>}
                          </span>
                        </Td>
                        <Td align="right">{count(row.requests_7d)}</Td>
                      </Tr>
                    ))}
                  </tbody>
                </Table>
              </TableFrame>
              <ul className="divide-y md:hidden">
                {rows.map((row) => (
                  <li key={row.id} className="flex flex-col gap-1 px-4 py-3">
                    <span className="flex items-center gap-2">
                      <span className="min-w-0 truncate font-medium">{row.id}</span>
                      <span className="ml-auto text-subtle-foreground">{count(row.requests_7d)}</span>
                    </span>
                    <span className="flex items-center gap-2 text-xs text-subtle-foreground">
                      <NextAccount route={routeOf(row, route)} />
                      <span className="ml-auto shrink-0 text-muted-foreground">
                        {row.context ? compact(row.context) : "—"} · {row.max_output ? compact(row.max_output) : "—"}
                      </span>
                    </span>
                  </li>
                ))}
              </ul>
            </>
          )}
        </>
      )}
    </Page>
  );
}

function Count({ label, count: total }: { label: string; count: number }) {
  return (
    <>
      {label}
      <span className="text-xs font-normal text-muted-foreground">{total}</span>
    </>
  );
}
