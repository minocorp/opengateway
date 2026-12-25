import { useQuery, useQueryClient } from "@tanstack/react-query";
import { CopyIcon, ExternalLinkIcon } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { toast } from "sonner";

import { cancelLogin, pasteLogin, retryLogin } from "@/api/actions";
import { errorMessage } from "@/api/client";
import { login } from "@/api/queries";
import { Button } from "@/components/ui/button";
import { Dialog, DialogBody, DialogContent, DialogFooter, DialogHeader } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Skeleton } from "@/components/ui/skeleton";
import { copy } from "@/lib/clipboard";

export function SignInDialog({
  loginId,
  onLoginId,
  onDone,
}: {
  loginId: string | null;
  onLoginId: (id: string | null) => void;
  onDone?: () => void;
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
    onLoginId(null);
    onDone?.();
  }, [state, client, onLoginId, onDone]);

  const close = () => {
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

  return (
    <Dialog open={loginId !== null} onOpenChange={(open) => !open && close()}>
      <DialogContent>
        <DialogHeader>{state ? `Sign in to ${state.name}` : "Sign in"}</DialogHeader>
        <DialogBody>
          {query.isError ? (
            <p className="text-bad">{errorMessage(query.error, "Could not load the sign-in")}</p>
          ) : !state ? (
            <Skeleton className="h-24" />
          ) : state.phase === "failed" ? (
            <p className="rounded-[10px] bg-bad-soft px-3.5 py-3 text-bad">{state.message ?? "The sign-in failed."}</p>
          ) : (
            <>
              <p className="text-subtle-foreground">{state.instruction}</p>
              {state.code ? (
                <div className="flex items-center gap-2 rounded-[10px] border px-3.5 py-2.5">
                  <code className="font-mono text-xl font-medium tracking-[0.12em]">{state.code}</code>
                  <Button variant="ghost" size="sm" className="ml-auto" onClick={() => void copy(state.code ?? "", "Code copied")}>
                    <CopyIcon />
                    Copy
                  </Button>
                </div>
              ) : null}
              <div className="flex flex-wrap gap-2">
                <Button asChild className="h-11 flex-1 md:h-8 md:flex-none">
                  <a href={state.link} target="_blank" rel="noreferrer noopener">
                    <ExternalLinkIcon />
                    Open sign-in page
                  </a>
                </Button>
                <Button variant="outline" className="h-11 flex-1 md:h-8 md:flex-none" onClick={() => void copy(state.link, "Link copied")}>
                  <CopyIcon />
                  Copy link
                </Button>
              </div>
              {state.field ? (
                <form
                  className="flex flex-col gap-1.5"
                  onSubmit={(event) => {
                    event.preventDefault();
                    if (!value.trim()) return;
                    void run(async () => {
                      const next = await pasteLogin(state.id, value.trim());
                      client.setQueryData(login(state.id).queryKey, next);
                      setValue("");
                    }, "Could not complete the sign-in");
                  }}
                >
                  <Label htmlFor="login-paste">{state.field}</Label>
                  <div className="flex gap-2">
                    <Input
                      id="login-paste"
                      autoComplete="off"
                      value={value}
                      disabled={busy || state.sent}
                      onChange={(event) => setValue(event.target.value)}
                      className="font-mono text-xs"
                    />
                    <Button type="submit" className="h-9" disabled={busy || state.sent || !value.trim()}>
                      Continue
                    </Button>
                  </div>
                </form>
              ) : null}
            </>
          )}
        </DialogBody>
        <DialogFooter>
          {state?.phase === "failed" ? (
            <>
              <Button variant="ghost" onClick={close}>
                Close
              </Button>
              <Button
                disabled={busy}
                onClick={() =>
                  void run(async () => {
                    const next = await retryLogin(state.id);
                    onLoginId(next.login_id);
                  }, "Could not restart the sign-in")
                }
              >
                Try again
              </Button>
            </>
          ) : (
            <Button variant="ghost" onClick={close}>
              Cancel
            </Button>
          )}
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
