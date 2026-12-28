import { CopyIcon } from "lucide-react";
import { type FormEvent, useState } from "react";

import { type CreateKeyPayload, createKey, finishIssued } from "@/api/actions";
import type { IssuedKey, KeyPolicy } from "@/api/types";
import { useAction } from "@/components/use-action";
import { Button } from "@/components/ui/button";
import { Dialog, DialogBody, DialogContent, DialogFooter, DialogHeader } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Segmented } from "@/components/ui/segmented";
import { Select } from "@/components/ui/select";
import { copy } from "@/lib/clipboard";

const BILLING_OPTIONS = [
  { value: "", label: "Any billing" },
  { value: "sub", label: "Subscription only" },
  { value: "api", label: "API pay-as-you-go only" },
];

export function parsePolicyForm(fields: {
  models: string;
  billing: string;
  rpm: string;
  tpm: string;
  dailyBudget: string;
  monthlyBudget: string;
}): KeyPolicy {
  const models = fields.models
    .split(",")
    .map((m) => m.trim())
    .filter(Boolean);
  const parsePosInt = (raw: string): number | undefined => {
    const n = Number(raw.trim());
    return Number.isFinite(n) && n > 0 ? Math.floor(n) : undefined;
  };
  const parsePosFloat = (raw: string): number | undefined => {
    const n = Number(raw.trim());
    return Number.isFinite(n) && n > 0 ? n : undefined;
  };
  const policy: KeyPolicy = {};
  if (models.length) policy.models = models;
  if (fields.billing === "sub" || fields.billing === "api") policy.billing = fields.billing;
  const rpm = parsePosInt(fields.rpm);
  if (rpm !== undefined) policy.rpm = rpm;
  const tpm = parsePosInt(fields.tpm);
  if (tpm !== undefined) policy.tpm = tpm;
  const daily = parsePosFloat(fields.dailyBudget);
  if (daily !== undefined) policy.daily_budget_usd = daily;
  const monthly = parsePosFloat(fields.monthlyBudget);
  if (monthly !== undefined) policy.monthly_budget_usd = monthly;
  return policy;
}

export function PolicyFields({
  models,
  setModels,
  billing,
  setBilling,
  rpm,
  setRpm,
  tpm,
  setTpm,
  dailyBudget,
  setDailyBudget,
  monthlyBudget,
  setMonthlyBudget,
  expiresIn,
  setExpiresIn,
}: {
  models: string;
  setModels: (value: string) => void;
  billing: string;
  setBilling: (value: string) => void;
  rpm: string;
  setRpm: (value: string) => void;
  tpm: string;
  setTpm: (value: string) => void;
  dailyBudget: string;
  setDailyBudget: (value: string) => void;
  monthlyBudget: string;
  setMonthlyBudget: (value: string) => void;
  expiresIn: string;
  setExpiresIn: (value: string) => void;
}) {
  return (
    <div className="flex flex-col gap-3 rounded-[10px] border bg-muted/30 p-3">
      <div className="flex flex-col gap-1.5">
        <Label htmlFor="policy-models">Allowed models (comma-separated globs)</Label>
        <Input
          id="policy-models"
          placeholder="claude-*, gemini-2.5-*"
          value={models}
          onChange={(event) => setModels(event.target.value)}
          className="font-mono text-xs"
        />
      </div>
      <div className="grid grid-cols-2 gap-2.5">
        <div className="flex flex-col gap-1.5">
          <Label htmlFor="policy-billing">Billing scope</Label>
          <Select label="Billing" value={billing} options={BILLING_OPTIONS} onChange={setBilling} className="h-9 w-full" />
        </div>
        <div className="flex flex-col gap-1.5">
          <Label htmlFor="policy-expires">Expires in</Label>
          <Input
            id="policy-expires"
            placeholder="e.g. 30d, 24h"
            value={expiresIn}
            onChange={(event) => setExpiresIn(event.target.value)}
            className="font-mono text-xs"
          />
        </div>
      </div>
      <div className="grid grid-cols-2 gap-2.5">
        <div className="flex flex-col gap-1.5">
          <Label htmlFor="policy-rpm">RPM limit</Label>
          <Input id="policy-rpm" inputMode="numeric" placeholder="unlimited" value={rpm} onChange={(event) => setRpm(event.target.value)} />
        </div>
        <div className="flex flex-col gap-1.5">
          <Label htmlFor="policy-tpm">TPM limit</Label>
          <Input id="policy-tpm" inputMode="numeric" placeholder="unlimited" value={tpm} onChange={(event) => setTpm(event.target.value)} />
        </div>
      </div>
      <div className="grid grid-cols-2 gap-2.5">
        <div className="flex flex-col gap-1.5">
          <Label htmlFor="policy-daily">Daily budget (USD)</Label>
          <Input
            id="policy-daily"
            inputMode="decimal"
            placeholder="unlimited"
            value={dailyBudget}
            onChange={(event) => setDailyBudget(event.target.value)}
          />
        </div>
        <div className="flex flex-col gap-1.5">
          <Label htmlFor="policy-monthly">Monthly budget (USD)</Label>
          <Input
            id="policy-monthly"
            inputMode="decimal"
            placeholder="unlimited"
            value={monthlyBudget}
            onChange={(event) => setMonthlyBudget(event.target.value)}
          />
        </div>
      </div>
    </div>
  );
}

export function CreateKeyDialog({ open, onOpenChange, origin }: { open: boolean; onOpenChange: (open: boolean) => void; origin: string }) {
  const [name, setName] = useState("");
  const [url, setUrl] = useState("");
  const [models, setModels] = useState("");
  const [billing, setBilling] = useState("");
  const [rpm, setRpm] = useState("");
  const [tpm, setTpm] = useState("");
  const [dailyBudget, setDailyBudget] = useState("");
  const [monthlyBudget, setMonthlyBudget] = useState("");
  const [expiresIn, setExpiresIn] = useState("");
  const [issued, setIssued] = useState<IssuedKey | null>(null);
  const [client, setClient] = useState("");
  const create = useAction((payload: CreateKeyPayload) => createKey(payload), {
    failure: "Could not create the key",
    invalidate: [["keys"]],
    onSuccess: (key) => {
      setIssued(key);
      setClient(key.snippets[0]?.client ?? "");
    },
  });
  const close = () => {
    if (issued) void finishIssued(issued.id).catch(() => undefined);
    setIssued(null);
    setName("");
    setUrl("");
    setModels("");
    setBilling("");
    setRpm("");
    setTpm("");
    setDailyBudget("");
    setMonthlyBudget("");
    setExpiresIn("");
    onOpenChange(false);
  };
  const submit = (event: FormEvent) => {
    event.preventDefault();
    if (!name.trim()) return;
    const policy = parsePolicyForm({ models, billing, rpm, tpm, dailyBudget, monthlyBudget });
    create.mutate({
      name: name.trim(),
      url: url.trim(),
      policy,
      expires_in: expiresIn.trim() || undefined,
    });
  };
  const snippet = issued?.snippets.find((entry) => entry.client === client) ?? issued?.snippets[0];
  return (
    <Dialog open={open} onOpenChange={(next) => !next && close()}>
      <DialogContent className="max-w-[600px]" onInteractOutside={(event) => issued && event.preventDefault()}>
        {issued ? (
          <>
            <DialogHeader>Key created</DialogHeader>
            <DialogBody>
              <div className="flex flex-col gap-2">
                <span className="font-medium">{issued.name}</span>
                <div className="flex gap-2">
                  <Input readOnly value={issued.key} aria-label="New key" className="bg-muted font-mono text-xs" onFocus={(event) => event.target.select()} />
                  <Button variant="outline" className="h-9" onClick={() => void copy(issued.key, "Key copied")}>
                    <CopyIcon />
                    Copy
                  </Button>
                </div>
                <span className="text-xs text-warn">Shown once.</span>
              </div>
              {snippet ? (
                <div className="flex flex-col gap-2.5">
                  <Segmented
                    label="Client"
                    value={snippet.client}
                    onChange={setClient}
                    className="[&>button]:h-8 md:[&>button]:h-7"
                    options={issued.snippets.map((entry) => ({ value: entry.client, label: entry.client }))}
                  />
                  {snippet.parts.map((part) => (
                    <div key={part.place} className="overflow-hidden rounded-[10px] border">
                      <div className="flex h-9 items-center border-b bg-muted pr-1.5 pl-3">
                        <span className="truncate font-mono text-xs text-subtle-foreground">{part.place}</span>
                        <Button variant="ghost" size="icon-sm" className="ml-auto" aria-label="Copy snippet" onClick={() => void copy(part.body, "Snippet copied")}>
                          <CopyIcon />
                        </Button>
                      </div>
                      <pre className="max-h-64 overflow-auto px-3.5 py-3 font-mono text-xs leading-relaxed">{part.body}</pre>
                    </div>
                  ))}
                </div>
              ) : null}
            </DialogBody>
            <DialogFooter>
              <Button onClick={close}>Done</Button>
            </DialogFooter>
          </>
        ) : (
          <form onSubmit={submit} className="flex min-h-0 flex-col">
            <DialogHeader>Create key</DialogHeader>
            <DialogBody>
              <div className="flex flex-col gap-1.5">
                <Label htmlFor="key-name">Name</Label>
                <Input id="key-name" autoFocus value={name} onChange={(event) => setName(event.target.value)} />
              </div>
              <div className="flex flex-col gap-1.5">
                <Label htmlFor="key-url">Gateway URL</Label>
                <Input id="key-url" inputMode="url" placeholder={origin} value={url} onChange={(event) => setUrl(event.target.value)} className="font-mono text-xs" />
              </div>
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
            </DialogBody>
            <DialogFooter>
              <Button variant="ghost" onClick={close}>
                Cancel
              </Button>
              <Button type="submit" disabled={create.isPending || !name.trim()}>
                Create key
              </Button>
            </DialogFooter>
          </form>
        )}
      </DialogContent>
    </Dialog>
  );
}
