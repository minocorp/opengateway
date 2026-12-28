import type { ReactNode } from "react";
import { useQuery } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { CopyIcon } from "lucide-react";

import { errorMessage } from "@/api/client";
import { requestDetail } from "@/api/queries";
import type { LogItem } from "@/api/types";
import { KeyValue, KeyValueGrid } from "@/components/key-value";
import { HttpStatus } from "@/components/status";
import { Button } from "@/components/ui/button";
import { Sheet, SheetBody, SheetContent, SheetFooter, SheetHeader } from "@/components/ui/sheet";
import { Skeleton } from "@/components/ui/skeleton";
import { copy } from "@/lib/clipboard";
import { clockSeconds, count, dateTime, seconds, usd } from "@/lib/format";
import { cn } from "@/lib/utils";

const API_NAMES: Record<string, string> = {
  messages: "Messages",
  responses: "Responses",
  chat: "Chat Completions",
  gemini: "Gemini",
  embeddings: "Embeddings",
  images: "Images",
  audio: "Audio",
  videos: "Videos",
  files: "Files",
  realtime: "OpenAI Realtime",
  gemini_live: "Gemini Live",
};

export function RequestSheet({ id, onClose, onSelect }: { id: number | undefined; onClose: () => void; onSelect: (id: number) => void }) {
  const query = useQuery({ ...requestDetail(id ?? 0), enabled: id !== undefined });
  const item = query.data?.request;
  return (
    <Sheet open={id !== undefined} onOpenChange={(open) => !open && onClose()}>
      <SheetContent>
        <SheetHeader title={item ? item.model : "Request"}>{item ? <HttpStatus status={item.status} tone={item.tone} /> : null}</SheetHeader>
        <SheetBody>
          {query.isError ? (
            <p className="text-subtle-foreground">{errorMessage(query.error, "Could not load the request")}</p>
          ) : !item || !query.data ? (
            <div className="flex flex-col gap-3">
              <Skeleton className="h-28" />
              <Skeleton className="h-24" />
            </div>
          ) : (
            <>
              <KeyValueGrid>
                <KeyValue label="Time">{dateTime(item.ts)}</KeyValue>
                <KeyValue label="Latency">
                  {seconds(item.duration_ms)}
                  {item.ttft_ms !== null ? ` (TTFT ${seconds(item.ttft_ms)})` : ""}
                </KeyValue>
                <KeyValue label="Account">
                  {item.account_id && !item.account_deleted ? (
                    <Link to="/accounts" search={{ account: item.account_id }} className="text-link hover:underline">
                      {item.account}
                    </Link>
                  ) : (
                    (item.account ?? "—")
                  )}
                </KeyValue>
                <KeyValue label="Key">{item.key ?? "—"}</KeyValue>
                <KeyValue label="API">{API_NAMES[item.api.toLowerCase()] ?? item.api}</KeyValue>
                <KeyValue label="Routing">
                  {item.reason}
                  {item.cache_status ? ` · cache ${item.cache_status}` : ""}
                </KeyValue>
                {item.requested_model && item.requested_model !== item.model ? (
                  <KeyValue label="Fallback">{`${item.requested_model} → ${item.model}`}</KeyValue>
                ) : null}
                {item.cost_usd !== null || item.estimated_value_usd !== null ? (
                  <KeyValue label="Cost">
                    {item.cost_usd && item.cost_usd > 0
                      ? usd(item.cost_usd)
                      : item.estimated_value_usd && item.estimated_value_usd > 0
                        ? `$0.00 (~${usd(item.estimated_value_usd)} value)`
                        : "$0.00"}
                  </KeyValue>
                ) : null}
              </KeyValueGrid>
              {item.error ? (
                <Block title="Error">
                  <pre className="overflow-x-auto rounded-[10px] bg-muted px-3.5 py-3 font-mono text-xs leading-relaxed whitespace-pre-wrap break-words text-subtle-foreground">
                    {item.error}
                  </pre>
                </Block>
              ) : null}
              {item.note ? (
                <Block title="Adapted">
                  <p className="rounded-[10px] bg-muted px-3.5 py-3 text-subtle-foreground">{item.note}</p>
                </Block>
              ) : null}
              <Block title="Tokens">
                <TokenGrid item={item} />
              </Block>
              {query.data.neighbours.length > 1 ? (
                <Block title="Session">
                  <ol className="overflow-hidden rounded-[10px] border">
                    {query.data.neighbours.map((row) => (
                      <li key={row.id} className="border-t first:border-t-0">
                        <button
                          type="button"
                          onClick={() => onSelect(row.id)}
                          className={cn(
                            "flex h-10 w-full items-center gap-2.5 px-3.5 text-left outline-none hover:bg-muted focus-visible:bg-muted",
                            row.id === item.id && "bg-muted",
                          )}
                        >
                          <span className="w-16 font-mono text-xs text-muted-foreground">{clockSeconds(row.ts)}</span>
                          <span className="min-w-0 flex-1 truncate">{row.account ?? "—"}</span>
                          <HttpStatus status={row.status} tone={row.tone} />
                        </button>
                      </li>
                    ))}
                  </ol>
                </Block>
              ) : null}
            </>
          )}
        </SheetBody>
        {item ? (
          <SheetFooter>
            {item.session ? (
              <Button variant="outline" asChild className="h-11 flex-1 md:h-8 md:flex-none">
                <Link to="/sessions/$id" params={{ id: item.session }}>
                  Open session
                </Link>
              </Button>
            ) : null}
            <Button variant="ghost" className="h-11 flex-1 md:h-8 md:flex-none" onClick={() => void copy(String(item.id), "Request ID copied")}>
              <CopyIcon />
              Copy request ID
            </Button>
          </SheetFooter>
        ) : null}
      </SheetContent>
    </Sheet>
  );
}

function Block({ title, children }: { title: string; children: ReactNode }) {
  return (
    <div className="flex flex-col gap-2.5">
      <h3 className="text-sm font-semibold">{title}</h3>
      {children}
    </div>
  );
}

function TokenGrid({ item }: { item: LogItem }) {
  const cells: [string, number | null][] = [
    ["Cache read", item.cache_read],
    ["Uncached input", item.input],
    ["Cache write", item.cache_write],
    ["Output", item.output],
  ];
  if (item.reasoning_tokens !== null) {
    cells.push(["Reasoning", item.reasoning_tokens]);
  }
  return (
    <div className="grid grid-cols-2 overflow-hidden rounded-[10px] border">
      {cells.map(([label, value], index) => (
        <div key={label} className={cn("px-3.5 py-2.5", index % 2 === 0 && "border-r", index < cells.length - (cells.length % 2 === 0 ? 2 : 1) && "border-b")}>
          <KeyValue label={label}>{value === null ? "—" : count(value)}</KeyValue>
        </div>
      ))}
    </div>
  );
}
