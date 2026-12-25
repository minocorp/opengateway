import { useQuery } from "@tanstack/react-query";
import { type FormEvent, type ReactNode, useEffect, useState } from "react";

import { addAccount, type NewAccount } from "@/api/actions";
import { errorMessage } from "@/api/client";
import { methods as methodsQuery } from "@/api/queries";
import type { MethodOption } from "@/api/types";
import { ProviderIcon } from "@/components/provider-icon";
import { useAction } from "@/components/use-action";
import { Button } from "@/components/ui/button";
import { Dialog, DialogBody, DialogContent, DialogFooter, DialogHeader } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Select } from "@/components/ui/select";
import { Skeleton } from "@/components/ui/skeleton";
import { cn } from "@/lib/utils";

import { SignInDialog } from "./sign-in";

export function AddAccountDialog({
  open,
  onOpenChange,
  onAdded,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onAdded: (id: string) => void;
}) {
  const catalog = useQuery({ ...methodsQuery(), enabled: open });
  const [provider, setProvider] = useState("");
  const [methodKey, setMethodKey] = useState("");
  const [name, setName] = useState("");
  const [named, setNamed] = useState(false);
  const [secret, setSecret] = useState("");
  const [url, setUrl] = useState("");
  const [api, setApi] = useState("");
  const [loginId, setLoginId] = useState<string | null>(null);

  const providers = catalog.data?.providers ?? [];
  const current = providers.find((entry) => entry.provider === provider) ?? providers[0];
  const method: MethodOption | undefined = current?.methods.find((entry) => entry.method === methodKey) ?? current?.methods[0];

  useEffect(() => {
    if (!open) return;
    setSecret("");
    setUrl("");
    setNamed(false);
  }, [open]);
  useEffect(() => {
    if (method && !named) setName(method.default_name);
  }, [method, named]);
  useEffect(() => {
    const first = catalog.data?.apis[0];
    if (first && !api) setApi(first.id);
  }, [catalog.data, api]);

  const create = useAction(addAccount, {
    failure: "Could not add the account",
    invalidate: [["accounts"], ["overview"], ["models"]],
    onSuccess: (result) => {
      if (result.status === "login") {
        setLoginId(result.login_id);
      } else {
        onAdded(result.id);
      }
    },
  });

  const submit = (event: FormEvent) => {
    event.preventDefault();
    if (!current || !method) return;
    const body: NewAccount = { provider: current.provider, method: method.method, name: name.trim() };
    if (method.secret_label) body.secret = secret.trim();
    if (method.custom) {
      body.url = url.trim();
      body.api = api;
    }
    create.mutate(body);
  };

  const ready = Boolean(method && name.trim() && (!method.secret_label || secret.trim()) && (!method.custom || url.trim()));

  return (
    <>
      <Dialog open={open && loginId === null} onOpenChange={onOpenChange}>
        <DialogContent className="max-w-[600px]">
          <form onSubmit={submit} className="flex min-h-0 flex-col">
            <DialogHeader>Add account</DialogHeader>
            <DialogBody>
              {catalog.isError ? (
                <p className="text-bad">{errorMessage(catalog.error, "Could not load providers")}</p>
              ) : !current || !method ? (
                <Skeleton className="h-64" />
              ) : (
                <>
                  <fieldset className="flex flex-col gap-2">
                    <legend className="mb-2 font-medium">Provider</legend>
                    <div className="grid grid-cols-2 gap-2 sm:grid-cols-3">
                      {providers.map((entry) => (
                        <label
                          key={entry.provider}
                          className={cn(
                            "flex h-11 cursor-pointer items-center gap-2.5 rounded-[10px] border px-3.5 font-semibold has-focus-visible:outline-1 has-focus-visible:outline-offset-2 has-focus-visible:outline-(--focus)",
                            entry.provider === current.provider ? "border-foreground" : "hover:bg-muted",
                            entry.provider === "custom" && "col-span-full",
                          )}
                        >
                          <input
                            type="radio"
                            name="provider"
                            value={entry.provider}
                            checked={entry.provider === current.provider}
                            onChange={() => {
                              setProvider(entry.provider);
                              setMethodKey("");
                            }}
                            className="sr-only"
                          />
                          <ProviderIcon provider={entry.provider} />
                          {entry.title}
                        </label>
                      ))}
                    </div>
                  </fieldset>
                  {current.methods.length > 1 ? (
                    <fieldset className="flex flex-col">
                      <legend className="mb-2 font-medium">Method</legend>
                      <div className="overflow-hidden rounded-[10px] border">
                        {current.methods.map((entry) => (
                          <label key={entry.method} className="flex cursor-pointer items-center gap-3 border-t px-3.5 py-3 first:border-t-0 has-[:checked]:bg-muted/60">
                            <input
                              type="radio"
                              name="method"
                              value={entry.method}
                              checked={entry.method === method.method}
                              onChange={() => setMethodKey(entry.method)}
                              className="size-4 accent-foreground"
                            />
                            <span className="flex flex-col">
                              <span className="font-medium">{entry.label}</span>
                              {entry.hint ? <span className="text-xs text-muted-foreground">{entry.hint}</span> : null}
                            </span>
                          </label>
                        ))}
                      </div>
                    </fieldset>
                  ) : null}
                  <Field id="account-name" label="Name">
                    <Input
                      id="account-name"
                      value={name}
                      onChange={(event) => {
                        setNamed(true);
                        setName(event.target.value);
                      }}
                    />
                  </Field>
                  {method.custom ? (
                    <>
                      <Field id="account-url" label="Base URL">
                        <Input id="account-url" inputMode="url" placeholder="https://" value={url} onChange={(event) => setUrl(event.target.value)} className="font-mono text-xs" />
                      </Field>
                      <Field id="account-api" label="API">
                        <Select
                          label="API"
                          value={api}
                          onChange={setApi}
                          options={(catalog.data?.apis ?? []).map((entry) => ({ value: entry.id, label: entry.label }))}
                          className="h-9 w-full"
                        />
                      </Field>
                    </>
                  ) : null}
                  {method.secret_label ? (
                    <Field id="account-secret" label={method.secret_label}>
                      <Input
                        id="account-secret"
                        type="password"
                        autoComplete="off"
                        value={secret}
                        placeholder={method.secret_hint}
                        onChange={(event) => setSecret(event.target.value)}
                        className="font-mono text-xs"
                      />
                    </Field>
                  ) : null}
                </>
              )}
            </DialogBody>
            <DialogFooter>
              <Button variant="ghost" onClick={() => onOpenChange(false)}>
                Cancel
              </Button>
              <Button type="submit" disabled={!ready || create.isPending}>
                {method?.flow ? "Continue" : "Add account"}
              </Button>
            </DialogFooter>
          </form>
        </DialogContent>
      </Dialog>
      <SignInDialog loginId={loginId} onLoginId={setLoginId} onDone={() => onOpenChange(false)} />
    </>
  );
}

function Field({ id, label, children }: { id: string; label: string; children: ReactNode }) {
  return (
    <div className="flex flex-col gap-1.5">
      <Label htmlFor={id}>{label}</Label>
      {children}
    </div>
  );
}
