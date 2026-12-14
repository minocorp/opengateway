import type { AccountState } from "@/api/types";
import { Badge } from "@/components/ui/badge";

export function Dot({ className }: { className: string }) {
  return <span aria-hidden className={`inline-block size-1.5 shrink-0 rounded-full ${className}`} />;
}

export function AccountStatus({ state }: { state: AccountState }) {
  switch (state.tone) {
    case "ok":
      return (
        <span className="inline-flex items-center gap-1.5 text-subtle-foreground">
          <Dot className="bg-ok" />
          Ready
        </span>
      );
    case "warn":
      return <Badge tone="warn">{shortState(state.text)}</Badge>;
    case "bad":
      return <Badge tone="bad">{shortState(state.text)}</Badge>;
    case "idle":
      return <Badge>{shortState(state.text)}</Badge>;
  }
}

function shortState(text: string): string {
  const colon = text.indexOf(":");
  return colon === -1 ? text : text.slice(0, colon);
}

export function HttpStatus({ status, tone }: { status: number; tone: "ok" | "warn" | "bad" | "idle" }) {
  switch (tone) {
    case "ok":
      return (
        <span className="inline-flex items-center gap-1.5 text-subtle-foreground">
          <Dot className="bg-ok" />
          {status}
        </span>
      );
    case "warn":
      return <Badge tone="warn">{status}</Badge>;
    case "bad":
      return <Badge tone="bad">{status}</Badge>;
    case "idle":
      return <Badge>{status}</Badge>;
  }
}
