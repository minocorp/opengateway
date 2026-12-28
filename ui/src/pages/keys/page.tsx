import { useQuery } from "@tanstack/react-query";
import { Link, useNavigate, useSearch } from "@tanstack/react-router";
import { EllipsisIcon, KeyRoundIcon, PlusIcon, SlidersHorizontalIcon, TextIcon, TrashIcon } from "lucide-react";
import { type FormEvent, useEffect, useMemo, useState } from "react";

import { revokeKey, updateKey } from "@/api/actions";
import { errorMessage } from "@/api/client";
import { keys } from "@/api/queries";
import type { KeySummary } from "@/api/types";
import { Empty, ErrorState } from "@/components/empty";
import { Page } from "@/components/page";
import { SearchInput } from "@/components/search-input";
import { useAction } from "@/components/use-action";
import { ConfirmDialog } from "@/components/ui/alert-dialog";
import { Button } from "@/components/ui/button";
import { Dialog, DialogBody, DialogContent, DialogFooter, DialogHeader } from "@/components/ui/dialog";
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuSeparator, DropdownMenuTrigger } from "@/components/ui/dropdown-menu";
import { Skeleton } from "@/components/ui/skeleton";
import { Table, TableFrame, Td, Th, Tr } from "@/components/ui/table";
import { ago, compact, count, day, usd } from "@/lib/format";

import { CreateKeyDialog, PolicyFields, parsePolicyForm } from "./create-key";

function summarizePolicy(row: KeySummary, now: number): string {
  const parts: string[] = [];
  if (row.expires_at !== null) {
    parts.push(row.expires_at <= now ? "expired" : `exp ${day(row.expires_at)}`);
  }
  if (row.policy.models?.length) parts.push(row.policy.models.join(","));
  if (row.policy.billing) parts.push(row.policy.billing);
  if (row.policy.rpm) parts.push(`${row.policy.rpm} rpm`);
  if (row.policy.tpm) parts.push(`${compact(row.policy.tpm)} tpm`);
  if (row.policy.daily_budget_usd) parts.push(`${usd(row.policy.daily_budget_usd)}/d`);
  if (row.policy.monthly_budget_usd) parts.push(`${usd(row.policy.monthly_budget_usd)}/mo`);
  return parts.length ? parts.join(" · ") : "Unrestricted";
}

function EditKeyPolicyDialog({ target, onClose }: { target: KeySummary | null; onClose: () => void }) {
  const [models, setModels] = useState("");
  const [billing, setBilling] = useState("");
  const [rpm, setRpm] = useState("");
  const [tpm, setTpm] = useState("");
  const [dailyBudget, setDailyBudget] = useState("");
  const [monthlyBudget, setMonthlyBudget] = useState("");
  const [expiresIn, setExpiresIn] = useState("");
  const [clearExpires, setClearExpires] = useState(false);

  useEffect(() => {
    if (!target) return;
    setModels(target.policy.models?.join(", ") ?? "");
    setBilling(target.policy.billing ?? "");
    setRpm(target.policy.rpm ? String(target.policy.rpm) : "");
    setTpm(target.policy.tpm ? String(target.policy.tpm) : "");
    setDailyBudget(target.policy.daily_budget_usd ? String(target.policy.daily_budget_usd) : "");
    setMonthlyBudget(target.policy.monthly_budget_usd ? String(target.policy.monthly_budget_usd) : "");
    setExpiresIn("");
    setClearExpires(false);
  }, [target]);

  const save = useAction(
    () => {
      if (!target) return Promise.reject(new Error("missing key"));
      const policy = parsePolicyForm({ models, billing, rpm, tpm, dailyBudget, monthlyBudget });
      return updateKey(target.id, {
        policy,
        expires_in: expiresIn.trim() || undefined,
        clear_expires: clearExpires,
      });
    },
    {
      failure: "Could not update policy",
      invalidate: [["keys"]],
      onSuccess: () => onClose(),
    },
  );

  const submit = (event: FormEvent) => {
    event.preventDefault();
    save.mutate(undefined);
  };

  return (
    <Dialog open={target !== null} onOpenChange={(open) => !open && onClose()}>
      <DialogContent className="max-w-[560px]">
        <form onSubmit={submit} className="flex min-h-0 flex-col">
          <DialogHeader>{target ? `Policy for ${target.name}` : "Edit policy"}</DialogHeader>
          <DialogBody>
            <PolicyFields
              models={models}
              setModels={setModels}
              billing={billing}
              setBilling={setBilling}
              rpm={rpm}
              setRpm={setRpm}
              tpm={tpm}
              setTpm={setTpm}
              dailyBudget={dailyBudget}
              setDailyBudget={setDailyBudget}
              monthlyBudget={monthlyBudget}
              setMonthlyBudget={setMonthlyBudget}
              expiresIn={expiresIn}
              setExpiresIn={setExpiresIn}
            />
            {target?.expires_at ? (
              <label className="flex items-center gap-2 text-xs text-subtle-foreground">
                <input
                  type="checkbox"
                  checked={clearExpires}
                  onChange={(event) => setClearExpires(event.target.checked)}
                />
                Remove current expiration ({day(target.expires_at)})
              </label>
            ) : null}
          </DialogBody>
          <DialogFooter>
            <Button variant="ghost" onClick={onClose}>
              Cancel
            </Button>
            <Button type="submit" disabled={save.isPending}>
              Save policy
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}

export function KeysPage() {
  const search = useSearch({ from: "/keys" });
  const navigate = useNavigate({ from: "/keys" });
  const query = useQuery(keys());
  const [creating, setCreating] = useState(false);
  const [editing, setEditing] = useState<KeySummary | null>(null);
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
        <DropdownMenuItem onSelect={() => setEditing(row)}>
          <SlidersHorizontalIcon />
          Edit policy
        </DropdownMenuItem>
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
                <Table className="min-w-[860px]">
                  <thead>
                    <tr>
                      <Th className="w-[15%]">Key</Th>
                      <Th className="w-[10%]">Created</Th>
                      <Th className="w-[13%]">Last used</Th>
                      <Th className="w-[24%]">Policy</Th>
                      <Th align="right" className="w-[10%]">30d req</Th>
                      <Th align="right" className="w-[10%]">30d spend</Th>
                      <Th className="w-[12%]">Last model</Th>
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
                        <Td className="max-w-0 truncate text-xs text-subtle-foreground" title={summarizePolicy(row, now)}>
                          {summarizePolicy(row, now)}
                        </Td>
                        <Td align="right">{count(row.requests_30d)}</Td>
                        <Td align="right" className="text-subtle-foreground">
                          {row.cost_30d_usd > 0 ? usd(row.cost_30d_usd) : "—"}
                        </Td>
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
                        <span className="truncate">{summarizePolicy(row, now)}</span>
                        <span className="ml-auto shrink-0">{row.cost_30d_usd > 0 ? usd(row.cost_30d_usd) : ""}</span>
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
      <EditKeyPolicyDialog target={editing} onClose={() => setEditing(null)} />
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
