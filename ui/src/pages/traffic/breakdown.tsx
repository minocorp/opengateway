import type { BreakdownRow } from "@/api/types";
import { Table, TableFrame, Td, Th, Tr } from "@/components/ui/table";
import { compact, count, percent, seconds, usd } from "@/lib/format";

function Share({ value }: { value: number }) {
  return (
    <span className="flex items-center gap-2.5">
      <span className="relative block h-1.5 flex-1 overflow-hidden rounded-full bg-muted">
        <span className="absolute inset-y-0 left-0 rounded-full bg-[var(--series-1)]" style={{ width: `${Math.max(0, Math.min(100, value * 100))}%` }} />
      </span>
      <span className="w-9 text-right text-xs text-subtle-foreground">{percent(value)}</span>
    </span>
  );
}

export function Breakdown({ rows, name }: { rows: BreakdownRow[]; name: string }) {
  if (!rows.length) return <p className="py-6 text-center text-muted-foreground">No matches</p>;
  return (
    <>
      <TableFrame className="hidden md:block">
        <Table className="min-w-[820px]">
          <thead>
            <tr>
              <Th className="w-[22%]">{name}</Th>
              <Th align="right" className="w-[10%]">Requests</Th>
              <Th align="right" className="w-[10%]">Tokens</Th>
              <Th align="right" className="w-[9%]">Spend</Th>
              <Th align="right" className="w-[9%]">Cache hit</Th>
              <Th align="right" className="w-[8%]">Errors</Th>
              <Th align="right" className="w-[8%]">TTFT</Th>
              <Th align="right" className="w-[8%]">p50</Th>
              <Th className="w-[16%]">Share</Th>
            </tr>
          </thead>
          <tbody>
            {rows.map((row) => (
              <Tr key={`${row.id ?? ""}${row.name}`}>
                <Td className="max-w-0 truncate font-medium">
                  {row.name}
                  {row.deleted ? <span className="ml-1.5 text-xs font-normal text-muted-foreground">removed</span> : null}
                </Td>
                <Td align="right">{count(row.requests)}</Td>
                <Td align="right">{compact(row.input + row.output)}</Td>
                <Td align="right" className="text-subtle-foreground">{row.cost_usd > 0 ? usd(row.cost_usd) : "—"}</Td>
                <Td align="right" className="text-subtle-foreground">{percent(row.cache_ratio)}</Td>
                <Td align="right" className="text-subtle-foreground">{count(row.errors)}</Td>
                <Td align="right" className="text-subtle-foreground">{seconds(row.ttft_p50_ms)}</Td>
                <Td align="right" className="text-subtle-foreground">{seconds(row.p50_ms)}</Td>
                <Td>
                  <Share value={row.share} />
                </Td>
              </Tr>
            ))}
          </tbody>
        </Table>
      </TableFrame>
      <ul className="divide-y overflow-hidden rounded-xl border bg-background md:hidden">
        {rows.map((row) => (
          <li key={`${row.id ?? ""}${row.name}`} className="flex flex-col gap-2 px-3.5 py-3">
            <div className="flex items-center gap-2">
              <span className="min-w-0 truncate font-medium">{row.name}</span>
              <span className="ml-auto">{count(row.requests)}</span>
            </div>
            <Share value={row.share} />
          </li>
        ))}
      </ul>
    </>
  );
}
