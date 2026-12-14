import { useQuery } from "@tanstack/react-query";
import { Link, useNavigate, useSearch } from "@tanstack/react-router";
import { EllipsisIcon, KeyRoundIcon, PlusIcon, TextIcon, TrashIcon } from "lucide-react";
import { useMemo, useState } from "react";

import { revokeKey } from "@/api/actions";
import { errorMessage } from "@/api/client";
import { keys } from "@/api/queries";
import type { KeySummary } from "@/api/types";
import { Empty, ErrorState } from "@/components/empty";
import { Page } from "@/components/page";
import { SearchInput } from "@/components/search-input";
import { useAction } from "@/components/use-action";
import { ConfirmDialog } from "@/components/ui/alert-dialog";
import { Button } from "@/components/ui/button";
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuSeparator, DropdownMenuTrigger } from "@/components/ui/dropdown-menu";
import { Skeleton } from "@/components/ui/skeleton";
import { Table, TableFrame, Td, Th, Tr } from "@/components/ui/table";
import { ago, compact, count, day } from "@/lib/format";

import { CreateKeyDialog } from "./create-key";

export function KeysPage() {
  const search = useSearch({ from: "/keys" });
  const navigate = useNavigate({ from: "/keys" });
  const query = useQuery(keys());
  const [creating, setCreating] = useState(false);
  const [revoking, setRevoking] = useState<KeySummary | null>(null);
  const revoke = useAction((id: string) => revokeKey(id), {
    failure: "Could not revoke the key",
    invalidate: [["keys"]],
    onSuccess: () => setRevoking(null),
  });
  const now = query.data?.now ?? Math.floor(Date.now() / 1000);
  const rows = useMemo(() => {
    const needle = search.q?.toLowerCase() ?? "";
    return (query.data?.rows ?? []).filter((row) => !needle || row.name.toLowerCase().includes(needle));
  }, [query.data, search.q]);

  const actions = (
    <>
      <Button className="hidden md:inline-flex" onClick={() => setCreating(true)}>
        <PlusIcon />
        Create key
      </Button>
      <Button variant="ghost" size="icon-touch" className="md:hidden" aria-label="Create key" onClick={() => setCreating(true)}>
        <PlusIcon className="size-5" />
      </Button>
    </>
  );

  const menu = (row: KeySummary) => (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <Button variant="ghost" size="icon-sm" className="max-md:size-11" aria-label={`Actions for ${row.name}`}>
          <EllipsisIcon className="size-4" />
        </Button>
      </DropdownMenuTrigger>
      <DropdownMenuContent>
        <DropdownMenuItem asChild>
          <Link to="/logs" search={{ key: row.name }}>
            <TextIcon />
            View logs
          </Link>
        </DropdownMenuItem>
        <DropdownMenuSeparator />
        <DropdownMenuItem destructive onSelect={() => setRevoking(row)}>
          <TrashIcon />
          Revoke
        </DropdownMenuItem>
      </DropdownMenuContent>
    </DropdownMenu>
  );

  return (
    <Page title="Keys" actions={actions} className="gap-0 p-0 md:gap-4 md:px-6 md:pt-5">
      {query.isError && !query.data ? (
        <div className="p-4 md:p-0">
          <ErrorState message={errorMessage(query.error, "Could not load keys")} onRetry={() => void query.refetch()} />
        </div>
      ) : !query.data ? (
        <div className="p-4 md:p-0">
          <Skeleton className="h-72 rounded-xl" />
        </div>
      ) : !query.data.rows.length ? (
        <Empty icon={KeyRoundIcon} title="No keys yet">
          <Button onClick={() => setCreating(true)}>
            <PlusIcon />
            Create key
          </Button>
        </Empty>
      ) : (
        <>
          <div className="border-b p-4 md:border-0 md:p-0">
            <SearchInput value={search.q ?? ""} onChange={(q) => void navigate({ search: { q: q || undefined }, replace: true })} placeholder="Filter keys" />
          </div>
          {!rows.length ? (
            <p className="py-10 text-center text-muted-foreground">No matches</p>
          ) : (
            <>
              <TableFrame className="hidden md:block">
                <Table className="min-w-[820px]">
                  <thead>
                    <tr>
                      <Th className="w-[18%]">Key</Th>
                      <Th className="w-[11%]">Created</Th>
                      <Th className="w-[16%]">Last used</Th>
                      <Th align="right" className="w-[13%]">30d requests</Th>
                      <Th align="right" className="w-[12%]">30d tokens</Th>
                      <Th className="w-[24%]">Last model</Th>
                      <Th className="w-[6%]">
                        <span className="sr-only">Actions</span>
                      </Th>
                    </tr>
                  </thead>
                  <tbody>
                    {rows.map((row) => (
                      <Tr key={row.id}>
                        <Td className="max-w-0 truncate font-medium">{row.name}</Td>
                        <Td className="text-subtle-foreground">{day(row.created_at)}</Td>
                        <Td>{row.last_used_at ? ago(row.last_used_at, now) : <span className="text-muted-foreground">Never</span>}</Td>
                        <Td align="right">{count(row.requests_30d)}</Td>
                        <Td align="right">{compact(row.tokens_30d)}</Td>
                        <Td className="max-w-0 truncate text-subtle-foreground">{row.last_model ?? "—"}</Td>
                        <Td align="right" className="py-0">
                          {menu(row)}
                        </Td>
                      </Tr>
                    ))}
                  </tbody>
                </Table>
              </TableFrame>
              <ul className="divide-y md:hidden">
                {rows.map((row) => (
                  <li key={row.id} className="flex items-center gap-2 py-1 pr-1 pl-4">
                    <div className="flex min-w-0 flex-1 flex-col gap-1 py-2">
                      <span className="flex items-center gap-2">
                        <span className="truncate font-medium">{row.name}</span>
                        <span className="ml-auto shrink-0 text-subtle-foreground">{count(row.requests_30d)}</span>
                      </span>
                      <span className="flex items-center gap-2 text-xs text-muted-foreground">
                        <span>{row.last_used_at ? ago(row.last_used_at, now) : "Never"}</span>
                        <span className="ml-auto truncate">{row.last_model}</span>
                      </span>
                    </div>
                    {menu(row)}
                  </li>
                ))}
              </ul>
            </>
          )}
        </>
      )}
      <CreateKeyDialog open={creating} onOpenChange={setCreating} origin={query.data?.origin ?? window.location.origin} />
      <ConfirmDialog
        open={revoking !== null}
        onOpenChange={(open) => !open && setRevoking(null)}
        title={`Revoke ${revoking?.name ?? "key"}?`}
        description="Clients using this key stop working immediately."
        action="Revoke"
        busy={revoke.isPending}
        onConfirm={() => revoking && revoke.mutate(revoking.id)}
      />
    </Page>
  );
}
