import { useQuery, useQueryClient } from "@tanstack/react-query";
import { CopyIcon, ExternalLinkIcon } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { toast } from "sonner";

import { cancelLogin, pasteLogin, retryLogin } from "@/api/actions";
import { errorMessage } from "@/api/client";
import { login } from "@/api/queries";
import type { LoginState } from "@/api/types";
import { Button } from "@/components/ui/button";
import { Dialog, DialogBody, DialogContent, DialogFooter, DialogHeader } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Skeleton } from "@/components/ui/skeleton";
import { copy } from "@/lib/clipboard";

function useSignInFlow({
  loginId,
  onLoginId,
  onDone,
}: {
  loginId: string | null;
  onLoginId: (id: string | null) => void;
  onDone?: (state: LoginState) => void;
}) {
  const client = useQueryClient();
  const query = useQuery({ ...login(loginId ?? ""), enabled: loginId !== null });
  const state = query.data?.id === loginId ? query.data : undefined;
  const [value, setValue] = useState("");
  const [busy, setBusy] = useState(false);
  const notified = useRef<string | null>(null);

  useEffect(() => {
    if (state?.phase !== "done" || notified.current === state.id) return;
    notified.current = state.id;
    if (state.message) {
      if (state.warn) toast.warning(state.message);
      else toast.success(state.message);
    }
    void client.invalidateQueries({ queryKey: ["accounts"] });
    void client.invalidateQueries({ queryKey: ["overview"] });
    void client.invalidateQueries({ queryKey: ["models"] });
    void client.invalidateQueries({ queryKey: ["accounts", "methods"] });
    onLoginId(null);
    onDone?.(state);
  }, [state, client, onLoginId, onDone]);

  const cancel = () => {
    if (loginId && state?.phase === "waiting") void cancelLogin(loginId).catch(() => undefined);
    setValue("");
    onLoginId(null);
  };

  const run = async (task: () => Promise<void>, failure: string) => {
    setBusy(true);
    try {
      await task();
    } catch (error) {
      toast.error(errorMessage(error, failure));
    } finally {
      setBusy(false);
    }
  };

  const submitPaste = () => {
    if (!state || !value.trim()) return;
    void run(async () => {
      const next = await pasteLogin(state.id, value.trim());
      client.setQueryData(login(state.id).queryKey, next);
      setValue("");
    }, "Could not complete the sign-in");
  };

  const retry = () => {
    if (!state) return;
    void run(async () => {
      const next = await retryLogin(state.id);
      onLoginId(next.login_id);
    }, "Could not restart the sign-in");
  };

  return { query, state, value, setValue, busy, cancel, submitPaste, retry };
}

function SignInBody({
  error,
  state,
  value,
  busy,
  onValue,
  onPaste,
}: {
  error: unknown;
  state: LoginState | undefined;
  value: string;
  busy: boolean;
  onValue: (next: string) => void;
  onPaste: () => void;
}) {
  if (error) {
    return <p className="text-bad">{errorMessage(error, "Could not load the sign-in")}</p>;
  }
  if (!state) {
    return <Skeleton className="h-24" />;
  }
  if (state.phase === "failed") {
    return <p className="rounded-[10px] bg-bad-soft px-3.5 py-3 text-bad">{state.message ?? "The sign-in failed."}</p>;
  }
  return (
    <>
      <p className="text-subtle-foreground">{state.instruction}</p>
      {state.code ? (
        <div className="flex items-center gap-2 rounded-[10px] border bg-muted/40 px-3.5 py-2.5">
          <code className="font-mono text-xl font-medium tracking-[0.12em]">{state.code}</code>
          <Button variant="ghost" size="sm" className="ml-auto" onClick={() => void copy(state.code ?? "", "Code copied")}>
            <CopyIcon />
            Copy
          </Button>
        </div>
      ) : null}
      <div className="flex flex-wrap gap-2">
        <Button asChild className="h-11 flex-1 md:h-9 md:flex-none">
          <a href={state.link} target="_blank" rel="noreferrer noopener">
            <ExternalLinkIcon />
            Open sign-in page
          </a>
        </Button>
        <Button variant="outline" className="h-11 flex-1 md:h-9 md:flex-none" onClick={() => void copy(state.link, "Link copied")}>
          <CopyIcon />
          Copy link
        </Button>
      </div>
      {state.field ? (
        <form
          className="flex flex-col gap-1.5"
          onSubmit={(event) => {
            event.preventDefault();
            onPaste();
          }}
        >
          <Label htmlFor="login-paste">{state.field}</Label>
          <div className="flex gap-2">
            <Input
              id="login-paste"
              autoComplete="off"
              autoFocus
              value={value}
              disabled={busy || state.sent}
              onChange={(event) => onValue(event.target.value)}
              className="font-mono text-xs"
            />
            <Button type="submit" className="h-9" disabled={busy || state.sent || !value.trim()}>
              Continue
            </Button>
          </div>
        </form>
      ) : null}
    </>
  );
}

export function SignInPanel({
  loginId,
  onLoginId,
  onDone,
}: {
  loginId: string;
  onLoginId: (id: string | null) => void;
  onDone?: (state: LoginState) => void;
}) {
  const flow = useSignInFlow({ loginId, onLoginId, onDone });
  return (
    <div className="flex flex-col gap-5 rounded-xl border bg-card p-5">
      <div className="flex items-center justify-between gap-2">
        <h3 className="text-sm font-semibold">{flow.state ? `Sign in to ${flow.state.name}` : "Starting sign-in…"}</h3>
        {flow.state?.phase === "waiting" ? (
          <span className="inline-flex items-center gap-1.5 text-xs text-muted-foreground">
            <span className="size-1.5 animate-pulse rounded-full bg-warn" />
            Waiting for sign-in
          </span>
        ) : null}
      </div>
      <div className="flex flex-col gap-4">
        <SignInBody
          error={flow.query.isError ? flow.query.error : null}
          state={flow.state}
          value={flow.value}
          busy={flow.busy}
          onValue={flow.setValue}
          onPaste={flow.submitPaste}
        />
      </div>
      <div className="flex items-center justify-end gap-2 border-t pt-4">
        {flow.state?.phase === "failed" ? (
          <>
            <Button variant="ghost" onClick={flow.cancel}>
              Back
            </Button>
            <Button disabled={flow.busy} onClick={flow.retry}>
              Try again
            </Button>
          </>
        ) : (
          <Button variant="ghost" onClick={flow.cancel}>
            Cancel sign-in
          </Button>
        )}
      </div>
    </div>
  );
}

export function SignInDialog({
  loginId,
  onLoginId,
  onDone,
}: {
  loginId: string | null;
  onLoginId: (id: string | null) => void;
  onDone?: () => void;
}) {
  const flow = useSignInFlow({ loginId, onLoginId, onDone: onDone ? () => onDone() : undefined });

  return (
    <Dialog open={loginId !== null} onOpenChange={(open) => !open && flow.cancel()}>
      <DialogContent>
        <DialogHeader>{flow.state ? `Sign in to ${flow.state.name}` : "Sign in"}</DialogHeader>
        <DialogBody>
          <SignInBody
            error={flow.query.isError ? flow.query.error : null}
            state={flow.state}
            value={flow.value}
            busy={flow.busy}
            onValue={flow.setValue}
            onPaste={flow.submitPaste}
          />
        </DialogBody>
        <DialogFooter>
          {flow.state?.phase === "failed" ? (
            <>
              <Button variant="ghost" onClick={flow.cancel}>
                Close
              </Button>
              <Button disabled={flow.busy} onClick={flow.retry}>
                Try again
              </Button>
            </>
          ) : (
            <Button variant="ghost" onClick={flow.cancel}>
              Cancel
            </Button>
          )}
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
