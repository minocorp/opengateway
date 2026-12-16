import { EllipsisIcon } from "lucide-react";

import type { AccountSummary } from "@/api/types";
import { ProviderIcon } from "@/components/provider-icon";
import { AccountStatus } from "@/components/status";
import { Table, TableFrame, Td, Th, Tr } from "@/components/ui/table";

import { UsageBars } from "./usage-bars";

export function AccountsTable({ rows, selected, onOpen }: { rows: AccountSummary[]; selected?: string; onOpen: (id: string) => void }) {
  return (
    <TableFrame>
      <Table className="min-w-[860px]">
        <thead>
          <tr>
            <Th className="w-[18%]">Account</Th>
            <Th className="w-[13%]">Provider</Th>
            <Th className="w-[17%]">Type</Th>
            <Th className="w-[11%]">Status</Th>
            <Th className="w-[27%]">Usage</Th>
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
              <Td className="max-w-0 truncate font-medium" title={account.name}>
                {account.name}
              </Td>
              <Td className="max-w-0">
                <span className="flex items-center gap-2">
                  <ProviderIcon provider={account.provider} />
                  <span className="truncate">{account.provider_title}</span>
                </span>
              </Td>
              <Td className="max-w-0 text-subtle-foreground">
                <span className="line-clamp-2 whitespace-normal" title={account.kind}>
                  {account.kind}
                </span>
              </Td>
              <Td>
                <AccountStatus state={account.state} />
              </Td>
              <Td className="py-2">
                <UsageBars windows={account.windows} stale={account.state.can_sign_in} />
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
              <span className="flex shrink-0 items-center gap-1 text-xs text-muted-foreground">
                <ProviderIcon provider={account.provider} className="size-3.5" />
                {account.provider_title}
              </span>
              <span className="ml-auto shrink-0">
                {account.state.tone === "ok" ? <span className="text-xs text-muted-foreground">{account.kind}</span> : <AccountStatus state={account.state} />}
              </span>
            </span>
            {!account.state.can_sign_in && account.windows.some((window) => window.used !== null || window.passed) ? (
              <span className="mt-1 block w-full">
                <UsageBars windows={account.windows} stale={account.state.can_sign_in} />
              </span>
            ) : null}
          </button>
        </li>
      ))}
    </ul>
  );
}
