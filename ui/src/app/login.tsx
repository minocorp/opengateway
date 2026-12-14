import { useQueryClient } from "@tanstack/react-query";
import { type FormEvent, useState } from "react";

import { signIn } from "@/api/actions";
import { errorMessage } from "@/api/client";
import { authStatus } from "@/api/queries";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";

export function Login() {
  const client = useQueryClient();
  const [token, setToken] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const submit = async (event: FormEvent) => {
    event.preventDefault();
    if (!token.trim()) return;
    setBusy(true);
    setError(null);
    try {
      await signIn(token.trim());
      await client.invalidateQueries();
      await client.fetchQuery(authStatus());
    } catch (failure) {
      setError(errorMessage(failure, "Sign-in failed"));
      setBusy(false);
    }
  };
  return (
    <div className="flex min-h-dvh items-center justify-center p-6">
      <form onSubmit={(event) => void submit(event)} className="flex w-full max-w-[360px] flex-col gap-5">
        <div className="flex flex-col items-center gap-3.5 text-center">
          <div className="flex size-10 items-center justify-center rounded-[10px] bg-foreground text-sidebar">
            <svg viewBox="0 0 24 24" className="size-[22px]" fill="none" stroke="currentColor" strokeWidth="2.2" strokeLinecap="round" strokeLinejoin="round">
              <path d="M4 12h6M14 12h6M10 7l4 5-4 5" />
            </svg>
          </div>
          <h1 className="text-xl font-semibold">Sign in to OpenGateway</h1>
        </div>
        <div className="flex flex-col gap-3.5 rounded-2xl border bg-background p-5 shadow-xs">
          <div className="flex flex-col gap-1.5">
            <Label htmlFor="token">Admin token</Label>
            <Input
              id="token"
              type="password"
              autoComplete="current-password"
              autoFocus
              value={token}
              aria-invalid={error ? true : undefined}
              onChange={(event) => setToken(event.target.value)}
              className="h-10"
            />
            {error ? <p className="text-xs text-bad">{error}</p> : null}
          </div>
          <Button type="submit" size="lg" disabled={busy || !token.trim()}>
            Sign in
          </Button>
        </div>
        <p className="text-center text-xs text-muted-foreground">
          Get a token with <code className="font-mono text-subtle-foreground">opengateway admin token</code>
        </p>
      </form>
    </div>
  );
}
