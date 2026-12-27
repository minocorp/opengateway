import { useQuery } from "@tanstack/react-query";
import { Link, useNavigate } from "@tanstack/react-router";
import { EllipsisIcon, LogInIcon, PencilIcon, PlusIcon, PowerIcon, PowerOffIcon, RefreshCwIcon, ShieldOffIcon, TrashIcon } from "lucide-react";
import { type FormEvent, type ReactNode, useState } from "react";

import {
  disableAccount,
  enableAccount,
  refreshAccountModels,
  refreshUsage,
  removeAccount,
  rename,
  signInAgain,
  unblock,
} from "@/api/actions";
import { errorMessage } from "@/api/client";
import { account as accountQuery } from "@/api/queries";
import type { AccountDetailBody, AccountState, Period } from "@/api/types";
import { QuotaChart, windowColors } from "@/charts/quota-chart";
import { KeyValue, KeyValueGrid } from "@/components/key-value";
import { PERIOD_SECS, PeriodTabs } from "@/components/period-tabs";
import { ProviderIcon } from "@/components/provider-icon";
import { AccountStatus } from "@/components/status";
import { useAction } from "@/components/use-action";
import { ConfirmDialog } from "@/components/ui/alert-dialog";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Dialog, DialogBody, DialogContent, DialogFooter, DialogHeader } from "@/components/ui/dialog";
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuSeparator, DropdownMenuTrigger } from "@/components/ui/dropdown-menu";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Sheet, SheetBody, SheetContent, SheetFooter, SheetHeader } from "@/components/ui/sheet";
import { Skeleton } from "@/components/ui/skeleton";
import { timeLabels } from "@/lib/axis";
import { ago, clock, clockSeconds, count, dayClock, percent, resetTime, seconds, span } from "@/lib/format";
import { cn } from "@/lib/utils";

import { SignInDialog } from "./sign-in";

const INVALIDATE = [["accounts"], ["overview"], ["models"]];

export function AccountSheet({
  id,
  range,
  onRange,
  onClose,
}: {
  id: string | undefined;
  range: Period;
  onRange: (range: Period) => void;
  onClose: () => void;
}) {
  const query = useQuery({ ...accountQuery(id ?? "", range), enabled: id !== undefined });
  const detail = query.data?.id === id ? query.data : undefined;
  return (
    <Sheet open={id !== undefined} onOpenChange={(open) => !open && onClose()}>
      <SheetContent>
        <SheetHeader title={detail?.name ?? "Account"}>{detail ? <AccountStatus state={detail.state} /> : null}</SheetHeader>
        {query.isError ? (
          <SheetBody>
            <p className="text-subtle-foreground">{errorMessage(query.error, "Could not load the account")}</p>
          </SheetBody>
        ) : !detail ? (
          <SheetBody>
            <Skeleton className="h-20" />
            <Skeleton className="h-48" />
          </SheetBody>
        ) : (
          <AccountDetail detail={detail} range={range} onRange={onRange} onRemoved={onClose} />
        )}
      </SheetContent>
    </Sheet>
  );
}

function AccountDetail({
  detail,
  range,
  onRange,
  onRemoved,
}: {
  detail: AccountDetailBody;
  range: Period;
  onRange: (range: Period) => void;
  onRemoved: () => void;
}) {
  const navigate = useNavigate();
  const [renaming, setRenaming] = useState(false);
  const [pasting, setPasting] = useState(false);
  const [removing, setRemoving] = useState(false);
  const [loginId, setLoginId] = useState<string | null>(null);
  const usage = useAction(refreshUsage, { failure: "Usage refresh failed", invalidate: INVALIDATE });
  const catalog = useAction(refreshAccountModels, { failure: "Model refresh failed", invalidate: INVALIDATE });
  const clear = useAction(unblock, { failure: "Could not clear the limit", invalidate: INVALIDATE });
  const disable = useAction(disableAccount, { failure: "Could not disable the account", invalidate: INVALIDATE });
  const enable = useAction(enableAccount, { failure: "Could not enable the account", invalidate: INVALIDATE });
  const remove = useAction(removeAccount, { failure: "Could not remove the account", invalidate: INVALIDATE, onSuccess: onRemoved });
  const again = useAction((accountId: string) => signInAgain(accountId), {
    failure: "Could not start the sign-in",
    onSuccess: (result) => {
      if (result && "status" in result && result.status === "login") setLoginId(result.login_id);
    },
  });
  const startSignIn = () => (detail.sign_in_mode === "paste" ? setPasting(true) : again.mutate(detail.id));
  const primary = detail.state.can_sign_in ? (
    <Button variant="default" className="h-11 flex-1 md:h-8 md:flex-none" disabled={again.isPending} onClick={startSignIn}>
      <LogInIcon />
      Sign in again
    </Button>
  ) : detail.state.enabled === false ? (
    <Button variant="default" className="h-11 flex-1 md:h-8 md:flex-none" disabled={enable.isPending} onClick={() => enable.mutate(detail.id)}>
      <PowerIcon />
      Enable
    </Button>
  ) : detail.state.can_unblock ? (
    <Button variant="outline" className="h-11 flex-1 md:h-8 md:flex-none" disabled={clear.isPending} onClick={() => clear.mutate(detail.id)}>
      <ShieldOffIcon />
      Clear limit
    </Button>
  ) : null;
  return (
    <>
      <SheetBody>
        <KeyValueGrid>
          <KeyValue label="Provider">
            <span className="flex items-center gap-2">
              <ProviderIcon provider={detail.provider} />
              {detail.provider_title}
            </span>
          </KeyValue>
          <KeyValue label="Type">{detail.kind}</KeyValue>
          <KeyValue label="Added">{dayClock(detail.created_at)}</KeyValue>
          <KeyValue label="Usage read">{detail.read_at ? ago(detail.read_at, detail.now) : "—"}</KeyValue>
        </KeyValueGrid>
        {detail.state.tone !== "ok" ? <StateNote state={detail.state} now={detail.now} /> : null}
        {detail.usage_error ? <p className="rounded-[10px] bg-warn-soft px-3.5 py-3 text-warn">{detail.usage_error}</p> : null}
        {detail.quota.length ? <Quota detail={detail} range={range} onRange={onRange} /> : null}
        <Block title="Last 24 hours">
          <KeyValueGrid>
            <KeyValue label="Requests">{count(detail.stats.requests_24h)}</KeyValue>
            <KeyValue label="Usage limits">{count(detail.stats.limits_24h)}</KeyValue>
            <KeyValue label="Errors">{count(detail.stats.errors_24h)}</KeyValue>
            <KeyValue label="Latency p50">{seconds(detail.stats.p50_ms)}</KeyValue>
          </KeyValueGrid>
        </Block>
        <Block title="Models" count={detail.models.length}>
          {detail.models.length ? (
            <div className="flex flex-wrap gap-1.5">
              {detail.models.map((model) => (
                <Badge key={model} tone="outline">
                  {model}
                </Badge>
              ))}
            </div>
          ) : (
            <p className="text-muted-foreground">None</p>
          )}
        </Block>
        {detail.sessions.length ? (
          <Block title="Pinned sessions">
            <ul className="overflow-hidden rounded-[10px] border">
              {detail.sessions.map((session) => (
                <li key={session.id} className="border-t first:border-t-0">
                  <Link to="/sessions/$id" params={{ id: session.id }} className="flex h-10 items-center gap-2.5 px-3.5 hover:bg-muted">
                    <span className="font-mono text-xs">{session.short}</span>
                    <span className="min-w-0 flex-1 truncate text-subtle-foreground">{session.model}</span>
                    <span className="font-mono text-xs text-muted-foreground">{clock(session.last_ts)}</span>
                  </Link>
                </li>
              ))}
            </ul>
          </Block>
        ) : null}
        {detail.errors.length ? (
          <Block title="Recent errors">
            <ul className="overflow-hidden rounded-[10px] border">
              {detail.errors.map((error) => (
                <li key={error.id} className="border-t first:border-t-0">
                  <Link to="/logs" search={{ request: error.id }} className="flex min-h-10 items-center gap-2.5 px-3.5 hover:bg-muted">
                    <span className="w-16 shrink-0 font-mono text-xs text-muted-foreground">{clockSeconds(error.ts)}</span>
                    <span className="min-w-0 flex-1 truncate text-subtle-foreground">{error.message}</span>
                  </Link>
                </li>
              ))}
            </ul>
          </Block>
        ) : null}
      </SheetBody>
      <SheetFooter>
        {primary}
        {detail.can_refresh_usage ? (
          <Button variant="outline" className="h-11 flex-1 md:h-8 md:flex-none" disabled={usage.isPending} onClick={() => usage.mutate(detail.id)}>
            <RefreshCwIcon className={usage.isPending ? "animate-spin" : undefined} />
            Refresh usage
          </Button>
        ) : null}
        <DropdownMenu>
          <DropdownMenuTrigger asChild>
            <Button variant="ghost" className="h-11 md:ml-auto md:h-8" aria-label="More actions">
              <EllipsisIcon />
              <span className="hidden md:inline">More</span>
            </Button>
          </DropdownMenuTrigger>
          <DropdownMenuContent>
            {detail.sign_in_mode !== "none" && !detail.state.can_sign_in ? (
              <DropdownMenuItem onSelect={startSignIn}>
                <LogInIcon />
                {detail.sign_in_mode === "paste" ? "Replace credential" : "Sign in again"}
              </DropdownMenuItem>
            ) : null}
            {detail.state.enabled === true ? (
              <DropdownMenuItem onSelect={() => disable.mutate(detail.id)}>
                <PowerOffIcon />
                Disable
              </DropdownMenuItem>
            ) : null}
            {detail.state.enabled === false ? (
              <DropdownMenuItem onSelect={() => enable.mutate(detail.id)}>
                <PowerIcon />
                Enable
              </DropdownMenuItem>
            ) : null}
            <DropdownMenuItem onSelect={() => catalog.mutate(detail.id)}>
              <RefreshCwIcon />
              Refresh models
            </DropdownMenuItem>
            <DropdownMenuItem onSelect={() => setRenaming(true)}>
              <PencilIcon />
              Rename
            </DropdownMenuItem>
            <DropdownMenuItem onSelect={() => void navigate({ to: "/accounts/new", search: { provider: detail.provider } })}>
              <PlusIcon />
              Add another {detail.provider_title}
            </DropdownMenuItem>
            <DropdownMenuSeparator />
            <DropdownMenuItem destructive onSelect={() => setRemoving(true)}>
              <TrashIcon />
              Remove
            </DropdownMenuItem>
          </DropdownMenuContent>
        </DropdownMenu>
      </SheetFooter>
      <RenameDialog open={renaming} onOpenChange={setRenaming} id={detail.id} name={detail.name} />
      <PasteDialog open={pasting} onOpenChange={setPasting} id={detail.id} label={detail.secret_label ?? "Credential"} />
      <ConfirmDialog
        open={removing}
        onOpenChange={setRemoving}
        title={`Remove ${detail.name}?`}
        description="Its credentials are deleted. Request history stays."
        action="Remove"
        busy={remove.isPending}
        onConfirm={() => remove.mutate(detail.id)}
      />
      <SignInDialog loginId={loginId} onLoginId={setLoginId} />
    </>
  );
}

function Quota({ detail, range, onRange }: { detail: AccountDetailBody; range: Period; onRange: (range: Period) => void }) {
  const colors = windowColors(detail.quota.length);
  const from = detail.now - PERIOD_SECS[range];
  return (
    <Block title="Usage" actions={<PeriodTabs value={range} onChange={onRange} className="[&>button]:h-8 md:[&>button]:h-[26px]" />}>
      <div className="grid gap-3" style={{ gridTemplateColumns: `repeat(${Math.max(2, detail.quota.length)}, minmax(0, 1fr))` }}>
        {detail.quota.map((line, index) => (
          <div key={line.key} className="flex min-w-0 flex-col gap-[3px]">
            <span className="flex items-center gap-1.5 text-xs text-subtle-foreground">
              <span className="size-2 shrink-0 rounded-full" style={{ background: colors[index] }} />
              <span className="truncate">{line.label}</span>
            </span>
            <span className="text-2xl leading-[1.15] font-semibold tracking-[-0.02em]">{percent(line.used)}</span>
            <span className="h-4 text-[11px] text-muted-foreground tabular-nums">{line.reset_at ? resetTime(line.reset_at, detail.now) : ""}</span>
          </div>
        ))}
      </div>
      <QuotaChart
        lines={detail.quota}
        from={from}
        to={detail.now}
        height={120}
        xLabels={timeLabels(from, detail.now, 3, detail.now)}
        when={(ts) => (range === "24h" ? clock(ts) : dayClock(ts))}
      />
    </Block>
  );
}

const NOTE_TONE: Record<AccountState["tone"], string> = {
  ok: "bg-ok-soft text-ok",
  warn: "bg-warn-soft text-warn",
  bad: "bg-bad-soft text-bad",
  idle: "bg-muted text-subtle-foreground",
};

function StateNote({ state, now }: { state: AccountState; now: number }) {
  const until = state.reset_at && state.reset_at > now ? ` until ${resetTime(state.reset_at, now)} (${span(state.reset_at - now)})` : "";
  return (
    <p className={cn("rounded-[10px] px-3.5 py-3", NOTE_TONE[state.tone])}>
      {state.text}
      {until}
    </p>
  );
}

function Block({ title, count: total, actions, children }: { title: string; count?: number; actions?: ReactNode; children: ReactNode }) {
  return (
    <section className="flex flex-col gap-3">
      <div className="flex min-h-8 items-center gap-2">
        <h3 className="text-sm font-semibold">{title}</h3>
        {total !== undefined ? <span className="text-muted-foreground">{total}</span> : null}
        {actions ? <div className="ml-auto">{actions}</div> : null}
      </div>
      {children}
    </section>
  );
}

function RenameDialog({ open, onOpenChange, id, name }: { open: boolean; onOpenChange: (open: boolean) => void; id: string; name: string }) {
  const [value, setValue] = useState(name);
  const action = useAction((next: string) => rename(id, next), {
    failure: "Rename failed",
    invalidate: INVALIDATE,
    onSuccess: () => onOpenChange(false),
  });
  const submit = (event: FormEvent) => {
    event.preventDefault();
    if (value.trim() && value.trim() !== name) action.mutate(value.trim());
  };
  return (
    <Dialog open={open} onOpenChange={(next) => (next ? setValue(name) : onOpenChange(false))}>
      <DialogContent className="max-w-[420px]">
        <form onSubmit={submit}>
          <DialogHeader>Rename account</DialogHeader>
          <DialogBody>
            <div className="flex flex-col gap-1.5">
              <Label htmlFor="rename">Name</Label>
              <Input id="rename" autoFocus value={value} onChange={(event) => setValue(event.target.value)} />
            </div>
          </DialogBody>
          <DialogFooter>
            <Button variant="ghost" onClick={() => onOpenChange(false)}>
              Cancel
            </Button>
            <Button type="submit" disabled={action.isPending || !value.trim() || value.trim() === name}>
              Save
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}

function PasteDialog({ open, onOpenChange, id, label }: { open: boolean; onOpenChange: (open: boolean) => void; id: string; label: string }) {
  const [value, setValue] = useState("");
  const action = useAction((secret: string) => signInAgain(id, secret), {
    failure: "Could not update the credential",
    invalidate: INVALIDATE,
    onSuccess: () => {
      setValue("");
      onOpenChange(false);
    },
  });
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="max-w-[460px]">
        <form
          onSubmit={(event) => {
            event.preventDefault();
            if (value.trim()) action.mutate(value.trim());
          }}
        >
          <DialogHeader>Replace credential</DialogHeader>
          <DialogBody>
            <div className="flex flex-col gap-1.5">
              <Label htmlFor="secret">{label}</Label>
              <Input id="secret" type="password" autoComplete="off" autoFocus value={value} onChange={(event) => setValue(event.target.value)} className="font-mono" />
            </div>
          </DialogBody>
          <DialogFooter>
            <Button variant="ghost" onClick={() => onOpenChange(false)}>
              Cancel
            </Button>
            <Button type="submit" disabled={action.isPending || !value.trim()}>
              Save
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}
