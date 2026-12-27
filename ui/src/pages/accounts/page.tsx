import { useQuery } from "@tanstack/react-query";
import { Link, useNavigate, useSearch } from "@tanstack/react-router";
import { PlusIcon, RefreshCwIcon } from "lucide-react";
import { useEffect, useMemo } from "react";

import { refreshAllUsage } from "@/api/actions";
import { errorMessage } from "@/api/client";
import { accounts } from "@/api/queries";
import type { AccountSummary } from "@/api/types";
import { ErrorState } from "@/components/empty";
import { Facet } from "@/components/facet";
import { Page } from "@/components/page";
import { SearchInput } from "@/components/search-input";
import { useAction } from "@/components/use-action";
import { Button } from "@/components/ui/button";
import { Segmented } from "@/components/ui/segmented";
import { Skeleton } from "@/components/ui/skeleton";

import { AccountSheet } from "./account-sheet";
import { AccountsList, AccountsTable } from "./accounts-table";
import { AddAccountWorkspace } from "./add-account";

const RANK = { bad: 0, warn: 1, idle: 2, ok: 3 } as const;

export function sortAccounts(list: AccountSummary[]): AccountSummary[] {
  return [...list].sort((a, b) => RANK[a.state.tone] - RANK[b.state.tone] || a.name.localeCompare(b.name));
}

export function AccountsPage() {
  const search = useSearch({ from: "/accounts" });
  const navigate = useNavigate({ from: "/accounts" });
  const query = useQuery(accounts());
  const set = (patch: Partial<typeof search>) => void navigate({ search: (prev) => ({ ...prev, ...patch }), replace: true });
  const refresh = useAction(refreshAllUsage, { failure: "Usage refresh failed", invalidate: [["accounts"], ["overview"]] });

  useEffect(() => {
    if (search.add === true) {
      void navigate({ to: "/accounts/new", search: search.provider ? { provider: search.provider } : {}, replace: true });
    }
  }, [search.add, search.provider, navigate]);

  const all = query.data?.accounts ?? [];
  const providers = useMemo(() => {
    const counts = new Map<string, { title: string; count: number }>();
    for (const account of all) {
      const entry = counts.get(account.provider) ?? { title: account.provider_title, count: 0 };
      entry.count += 1;
      counts.set(account.provider, entry);
    }
    return [...counts.entries()];
  }, [all]);
  const provider = providers.some(([id]) => id === search.provider) ? search.provider : undefined;
  const rows = useMemo(() => {
    const needle = search.q?.toLowerCase() ?? "";
    return sortAccounts(
      all.filter(
        (account) =>
          (!provider || account.provider === provider) &&
          (!search.status || account.state.tone === "bad" || account.state.tone === "warn") &&
          (!needle || account.name.toLowerCase().includes(needle) || account.kind.toLowerCase().includes(needle)),
      ),
    );
  }, [all, provider, search.q, search.status]);

  if (query.data && !all.length) {
    return (
      <Page title="Accounts" className="min-h-0 max-w-none flex-1 gap-0 p-0 md:flex-row md:overflow-hidden md:p-0">
        <AddAccountWorkspace
          initialProvider={search.provider}
          onAdded={(id) => void navigate({ to: "/accounts", search: { account: id }, replace: true })}
        />
      </Page>
    );
  }

  const open = (account: string) => set({ account });
  const addSearch = provider ? { provider } : {};
  const actions = (
    <>
      <Button variant="outline" className="hidden md:inline-flex" disabled={refresh.isPending} onClick={() => refresh.mutate(undefined)}>
        <RefreshCwIcon className={refresh.isPending ? "animate-spin" : undefined} />
        Refresh usage
      </Button>
      <Button asChild className="hidden md:inline-flex">
        <Link to="/accounts/new" search={addSearch}>
          <PlusIcon />
          Add account
        </Link>
      </Button>
      <Button asChild variant="ghost" size="icon-touch" className="md:hidden" aria-label="Add account">
        <Link to="/accounts/new" search={addSearch}>
          <PlusIcon className="size-5" />
        </Link>
      </Button>
    </>
  );

  return (
    <Page title="Accounts" actions={actions} className="gap-0 p-0 md:gap-4 md:px-6 md:pt-5">
      {query.isError && !query.data ? (
        <div className="p-4 md:p-0">
          <ErrorState message={errorMessage(query.error, "Could not load accounts")} onRetry={() => void query.refetch()} />
        </div>
      ) : !query.data ? (
        <div className="flex flex-col gap-2 p-4 md:p-0">
          <Skeleton className="h-8 w-80" />
          <Skeleton className="h-[480px] rounded-xl" />
        </div>
      ) : (
        <>
          <div className="flex flex-col gap-2.5 border-b p-4 md:flex-row md:flex-wrap md:items-center md:gap-2 md:border-0 md:p-0">
            <SearchInput value={search.q ?? ""} onChange={(q) => set({ q: q || undefined })} placeholder="Filter accounts" className="md:order-2" />
            <div className="-mx-4 overflow-x-auto px-4 [scrollbar-width:none] md:order-1 md:mx-0 md:px-0">
              <Segmented
                label="Provider"
                value={provider ?? "all"}
                onChange={(value) => set({ provider: value === "all" ? undefined : value })}
                size="default"
                className="w-max [&>button]:h-9 md:[&>button]:h-[26px]"
                options={[
                  { value: "all", label: <Count label="All" count={all.length} /> },
                  ...providers.map(([id, entry]) => ({ value: id, label: <Count label={entry.title} count={entry.count} /> })),
                ]}
              />
            </div>
            <div className="hidden md:order-3 md:block">
              <Facet
                label="Status"
                value={search.status}
                options={[{ value: "attention", label: "Needs attention" }]}
                onChange={(value) => set({ status: value as typeof search.status })}
              />
            </div>
          </div>
          {rows.length ? (
            <>
              <div className="hidden md:block">
                <AccountsTable rows={rows} selected={search.account} onOpen={open} />
              </div>
              <div className="md:hidden">
                <AccountsList rows={rows} onOpen={open} />
              </div>
            </>
          ) : (
            <p className="py-10 text-center text-muted-foreground">No matches</p>
          )}
        </>
      )}
      <AccountSheet
        id={search.account}
        range={search.range ?? "24h"}
        onRange={(range) => set({ range: range === "24h" ? undefined : range })}
        onClose={() => set({ account: undefined, range: undefined })}
      />
    </Page>
  );
}

function Count({ label, count }: { label: string; count: number }) {
  return (
    <>
      {label}
      <span className="text-xs font-normal text-muted-foreground">{count}</span>
    </>
  );
}
