import { useCallback, useEffect, useRef, useState } from "react";

import { errorMessage, query, request } from "./client";
import type { LogItem, LogsBody } from "./types";

export interface LogFilters {
  q?: string;
  outcome?: "error" | "limit";
  account?: string;
  model?: string;
  key?: string;
}

const KEEP = 2000;

function merge(fresh: LogItem[], rows: LogItem[]): LogItem[] {
  const seen = new Set(rows.map((row) => row.id));
  const added = fresh.filter((row) => !seen.has(row.id));
  return added.length ? [...added, ...rows].slice(0, KEEP) : rows;
}

export function useLogStream(filters: LogFilters, live: boolean) {
  const [rows, setRows] = useState<LogItem[]>([]);
  const [next, setNext] = useState<number | null>(null);
  const [loading, setLoading] = useState(true);
  const [loadingMore, setLoadingMore] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const params = query({ ...filters });
  const generation = useRef(0);

  useEffect(() => {
    const mine = ++generation.current;
    setLoading(true);
    request<LogsBody>(`/logs${params}`).then(
      (body) => {
        if (generation.current !== mine) return;
        setRows(body.rows);
        setNext(body.next_before);
        setError(null);
        setLoading(false);
      },
      (failure: unknown) => {
        if (generation.current !== mine) return;
        setError(errorMessage(failure, "Could not load logs"));
        setLoading(false);
      },
    );
  }, [params]);

  useEffect(() => {
    if (!live) return;
    const latest = () =>
      request<LogsBody>(`/logs${params}`).then(
        (body) => setRows((rows) => merge(body.rows, rows)),
        () => undefined,
      );
    const source = new EventSource(`/admin/api/logs/stream${params}`, { withCredentials: true });
    let poll: ReturnType<typeof setInterval> | undefined;
    source.addEventListener("log", (event) => {
      const item = JSON.parse((event as MessageEvent<string>).data) as LogItem;
      setRows((rows) => merge([item], rows));
    });
    source.addEventListener("resync", () => void latest());
    source.addEventListener("error", () => {
      if (source.readyState === EventSource.CLOSED && poll === undefined) {
        poll = setInterval(() => {
          if (!document.hidden) void latest();
        }, 4000);
      }
    });
    return () => {
      source.close();
      if (poll !== undefined) clearInterval(poll);
    };
  }, [params, live]);

  const loadMore = useCallback(() => {
    if (next === null || loadingMore) return;
    const mine = generation.current;
    setLoadingMore(true);
    request<LogsBody>(`/logs${query({ ...filters, before: next })}`).then(
      (body) => {
        if (generation.current !== mine) return;
        setRows((rows) => {
          const seen = new Set(rows.map((row) => row.id));
          return [...rows, ...body.rows.filter((row) => !seen.has(row.id))];
        });
        setNext(body.next_before);
        setLoadingMore(false);
      },
      () => setLoadingMore(false),
    );
  }, [filters, next, loadingMore]);

  return { rows, loading, error, hasMore: next !== null, loadingMore, loadMore };
}
