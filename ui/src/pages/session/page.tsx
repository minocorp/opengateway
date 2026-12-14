import { useQuery } from "@tanstack/react-query";
import { Link, useParams } from "@tanstack/react-router";
import { CopyIcon } from "lucide-react";

import { errorMessage } from "@/api/client";
import { session } from "@/api/queries";
import type { SessionTurn } from "@/api/types";
import { Legend } from "@/charts/frame";
import { Timeline } from "@/charts/timeline";
import { ErrorState } from "@/components/empty";
import { Page } from "@/components/page";
import { Panel } from "@/components/section";
import { StatCard, StatGrid } from "@/components/stat-card";
import { HttpStatus } from "@/components/status";
import { Button } from "@/components/ui/button";
import { Skeleton } from "@/components/ui/skeleton";
import { Table, TableFrame, Td, Th, Tr } from "@/components/ui/table";
import { copy } from "@/lib/clipboard";
import { compact, logTime, seconds, span } from "@/lib/format";

const SERIES = ["var(--series-1)", "var(--series-3)", "var(--series-4)", "var(--series-5)", "var(--series-2)"];

export function SessionPage() {
  const { id } = useParams({ from: "/sessions/$id" });
  const query = useQuery(session(id));
  const body = query.data;
  const palette = new Map((body?.accounts ?? []).map((name, index) => [name, SERIES[index % SERIES.length] ?? ""]));
  const color = (turn: SessionTurn) => (turn.tone === "warn" ? "var(--warn)" : turn.tone === "bad" ? "var(--bad)" : (palette.get(turn.account ?? "") ?? "var(--series-6)"));
  const total = (turn: SessionTurn) => turn.input + turn.cache_read + turn.cache_write + turn.output;
  const crumb = (
    <>
      <Link to="/logs" className="hidden font-medium text-muted-foreground hover:text-foreground sm:inline">
        Logs
      </Link>
      <span className="hidden text-muted-foreground sm:inline">/</span>
    </>
  );
  return (
    <Page
      title={<span className="font-mono text-sm">{id}</span>}
      crumb={crumb}
      actions={
        <Button variant="ghost" onClick={() => void copy(id, "Session ID copied")} className="hidden sm:inline-flex">
          <CopyIcon />
          Copy ID
        </Button>
      }
    >
      {query.isError ? (
        <ErrorState message={errorMessage(query.error, "Could not load the session")} />
      ) : !body ? (
        <Skeleton className="h-96 rounded-xl" />
      ) : (
        <>
          <StatGrid>
            <StatCard label="Requests" value={body.requests.toLocaleString("en-US")} />
            <StatCard label="Tokens" value={compact(body.turns.reduce((sum, turn) => sum + total(turn), 0))} />
            <StatCard label="Duration" value={span(body.last_ts - body.first_ts)} />
            <StatCard label="Accounts" value={body.accounts.length} />
          </StatGrid>
          <Panel title="Timeline">
            <Timeline turns={body.turns} color={color} />
            <Legend
              items={[
                ...body.accounts.map((name) => ({ color: palette.get(name) ?? "", label: name })),
                ...(body.turns.some((turn) => turn.tone === "warn") ? [{ color: "var(--warn)", label: "Usage limit" }] : []),
                ...(body.turns.some((turn) => turn.tone === "bad") ? [{ color: "var(--bad)", label: "Error" }] : []),
              ]}
            />
          </Panel>
          <TableFrame>
            <Table className="min-w-[560px]">
              <thead>
                <tr>
                  <Th className="w-[18%]">Time</Th>
                  <Th className="w-[34%]">Account</Th>
                  <Th align="right" className="w-[16%]">Tokens</Th>
                  <Th align="right" className="w-[16%]">Latency</Th>
                  <Th align="right" className="w-[16%]">Status</Th>
                </tr>
              </thead>
              <tbody>
                {[...body.turns].reverse().map((turn) => (
                  <Tr key={turn.id}>
                    <Td className="font-mono text-xs text-muted-foreground">
                      <Link to="/logs" search={{ request: turn.id }} className="hover:text-foreground">
                        {logTime(turn.ts, body.last_ts)}
                      </Link>
                    </Td>
                    <Td>{turn.account ?? "—"}</Td>
                    <Td align="right">{total(turn) ? compact(total(turn)) : "—"}</Td>
                    <Td align="right" className="text-subtle-foreground">{seconds(turn.duration_ms)}</Td>
                    <Td align="right">
                      <HttpStatus status={turn.status} tone={turn.tone} />
                    </Td>
                  </Tr>
                ))}
              </tbody>
            </Table>
          </TableFrame>
        </>
      )}
    </Page>
  );
}
