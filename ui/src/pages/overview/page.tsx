import { useQuery } from "@tanstack/react-query";
import { Link, useNavigate, useSearch } from "@tanstack/react-router";
import { ChartLineIcon, PlusIcon, UsersIcon } from "lucide-react";

import { errorMessage } from "@/api/client";
import { overview } from "@/api/queries";
import { Empty, ErrorState } from "@/components/empty";
import { Page } from "@/components/page";
import { PERIOD_SECS, PeriodTabs } from "@/components/period-tabs";
import { Section } from "@/components/section";
import { Button } from "@/components/ui/button";
import { Skeleton } from "@/components/ui/skeleton";

import { CapacityCard } from "./capacity-card";
import { TokensChart, TopModels, UsageStats } from "./usage";

export function OverviewPage() {
  const { range = "24h" } = useSearch({ from: "/" });
  const navigate = useNavigate({ from: "/" });
  const query = useQuery(overview(range));
  const body = query.data;
  const setRange = (next: typeof range) => void navigate({ search: { range: next }, replace: true });

  if (body && body.accounts === 0) {
    return (
      <Page title="Overview">
        <Empty icon={UsersIcon} title="No accounts yet">
          <Button asChild>
            <Link to="/accounts" search={{ add: true }}>
              <PlusIcon />
              Add account
            </Link>
          </Button>
        </Empty>
      </Page>
    );
  }

  return (
    <Page title="Overview" actions={<PeriodTabs value={range} onChange={setRange} className="hidden md:flex" />} className="gap-6 md:gap-8">
      <PeriodTabs value={range} onChange={setRange} fill className="md:hidden" />
      {query.isError && !body ? (
        <ErrorState message={errorMessage(query.error, "Could not load the overview")} onRetry={() => void query.refetch()} />
      ) : !body ? (
        <div className="flex flex-col gap-4">
          <Skeleton className="h-6 w-24" />
          <div className="grid grid-cols-1 gap-3 md:grid-cols-[repeat(auto-fill,minmax(250px,1fr))] md:gap-4">
            <Skeleton className="h-[264px] rounded-xl" />
            <Skeleton className="h-[264px] rounded-xl" />
          </div>
        </div>
      ) : (
        <>
          {body.capacity.length ? (
            <Section title="Capacity">
              <div className="grid grid-cols-1 gap-3 md:grid-cols-[repeat(auto-fill,minmax(250px,1fr))] md:gap-4">
                {body.capacity.map((pool) => (
                  <Link key={pool.provider} to="/accounts" search={{ provider: pool.provider }} className="block h-full rounded-xl">
                    <CapacityCard pool={pool} from={body.now - PERIOD_SECS[body.range]} now={body.now} />
                  </Link>
                ))}
              </div>
            </Section>
          ) : null}
          {body.usage.current.requests ? (
            <Section title="Usage">
              <UsageStats current={body.usage.current} previous={body.usage.previous} />
              <div className="flex flex-col gap-3 md:flex-row md:flex-wrap md:gap-4">
                <div className="min-w-0 md:flex-[2_1_560px]">
                  <TokensChart body={body} />
                </div>
                <div className="min-w-0 md:flex-[1_1_300px]">
                  <TopModels models={body.usage.models} />
                </div>
              </div>
            </Section>
          ) : (
            <Empty icon={ChartLineIcon} title="No requests in this period" />
          )}
        </>
      )}
    </Page>
  );
}
