import { EllipsisIcon } from "lucide-react";

import type { AccountSummary } from "@/api/types";
import { AccountStatus } from "@/components/status";
import { Table, TableFrame, Td, Th, Tr } from "@/components/ui/table";

import { Remaining } from "./remaining";

export function AccountsTable({ rows, selected, onOpen }: { rows: AccountSummary[]; selected?: string; onOpen: (id: string) => void }) {
  return (
    <TableFrame>
      <Table className="min-w-[860px]">
        <thead>
          <tr>
            <Th className="w-[19%]">Account</Th>
            <Th className="w-[11%]">Provider</Th>
            <Th className="w-[13%]">Type</Th>
            <Th className="w-[12%]">Status</Th>
            <Th className="w-[31%]">Remaining</Th>
            <Th align="right" className="w-[8%]">Models</Th>
            <Th className="w-[6%]">
              <span className="sr-only">Open</span>
            </Th>
          </tr>
        </thead>
        <tbody>
          {rows.map((account) => (
            <Tr
              key={account.id}
              data-selected={account.id === selected}
              tabIndex={0}
              onClick={() => onOpen(account.id)}
              onKeyDown={(event) => {
                if (event.key === "Enter") onOpen(account.id);
              }}
              className="cursor-pointer outline-none focus-visible:[&>td]:bg-muted"
            >
              <Td className="max-w-0 truncate font-medium">{account.name}</Td>
              <Td>{account.provider_title}</Td>
              <Td className="max-w-0 truncate text-subtle-foreground">{account.kind}</Td>
              <Td>
                <AccountStatus state={account.state} />
              </Td>
              <Td className="py-2">
                <Remaining windows={account.windows} stale={account.state.can_sign_in} />
              </Td>
              <Td align="right" className="text-subtle-foreground">
                {account.models_count}
              </Td>
              <Td align="right">
                <EllipsisIcon className="ml-auto size-4 text-muted-foreground" aria-hidden />
              </Td>
            </Tr>
          ))}
        </tbody>
      </Table>
    </TableFrame>
  );
}

export function AccountsList({ rows, onOpen }: { rows: AccountSummary[]; onOpen: (id: string) => void }) {
  return (
    <ul className="divide-y">
      {rows.map((account) => (
        <li key={account.id}>
          <button type="button" onClick={() => onOpen(account.id)} className="flex w-full flex-col gap-1 px-4 py-3 text-left active:bg-muted">
            <span className="flex w-full items-center gap-2">
              <span className="min-w-0 truncate font-medium">{account.name}</span>
              <span className="shrink-0 text-xs text-muted-foreground">{account.provider_title}</span>
              <span className="ml-auto shrink-0">
                {account.state.tone === "ok" ? <span className="text-xs text-muted-foreground">{account.kind}</span> : <AccountStatus state={account.state} />}
              </span>
            </span>
            {!account.state.can_sign_in && account.windows.some((window) => window.used !== null || window.passed) ? (
              <span className="mt-1 block w-full">
                <Remaining windows={account.windows} stale={account.state.can_sign_in} />
              </span>
            ) : null}
          </button>
        </li>
      ))}
    </ul>
  );
}
