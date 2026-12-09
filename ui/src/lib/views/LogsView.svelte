<script lang="ts">
  import { api, pollWhileVisible } from "../api";
  import { compact, duration, logTime } from "../format";
  import { router } from "../router.svelte";
  import type { LogItem, LogsBody } from "../types";

  interface Props {
    selectedRequestId: number | null;
    onInspectRequest: (id: number) => void;
  }

  let { selectedRequestId, onInspectRequest }: Props = $props();

  let rows = $state<LogItem[]>([]);
  let nextBefore = $state<number | null>(null);
  let scannedOut = $state(false);
  let loading = $state(true);
  let loadingMore = $state(false);
  let error = $state<string | null>(null);
  let live = $state(true);
  let streamState = $state<"connected" | "polling" | "paused">("paused");
  let nowSec = $state(Math.floor(Date.now() / 1000));
  let searchInputEl = $state<HTMLInputElement | null>(null);

  const q = $derived(router.route.params.get("q") ?? "");
  const accountId = $derived(router.route.params.get("account_id") ?? "");
  const account = $derived(router.route.params.get("account") ?? "");
  const keyId = $derived(router.route.params.get("key_id") ?? "");
  const key = $derived(router.route.params.get("key") ?? "");
  const model = $derived(router.route.params.get("model") ?? "");
  const apiFilter = $derived(router.route.params.get("api") ?? "");
  const outcome = $derived(router.route.params.get("outcome") ?? "");

  let searchDraft = $state("");
  let searchTimer: ReturnType<typeof setTimeout> | null = null;

  $effect(() => {
    searchDraft = q;
  });

  function buildQuery(before?: number | null): string {
    const sp = new URLSearchParams();
    if (q) sp.set("q", q);
    if (accountId) sp.set("account_id", accountId);
    if (account) sp.set("account", account);
    if (keyId) sp.set("key_id", keyId);
    if (key) sp.set("key", key);
    if (model) sp.set("model", model);
    if (apiFilter) sp.set("api", apiFilter);
    if (outcome) sp.set("outcome", outcome);
    if (before) sp.set("before", String(before));
    return sp.toString();
  }

  async function loadInitial() {
    loading = true;
    try {
      const qs = buildQuery();
      const res = await api<LogsBody>(qs ? `/logs?${qs}` : "/logs");
      rows = res.rows;
      nextBefore = res.next_before;
      scannedOut = res.scanned_out;
      nowSec = Math.floor(Date.now() / 1000);
      error = null;
    } catch (err) {
      error = err instanceof Error ? err.message : "Failed to load logs";
    } finally {
      loading = false;
    }
  }

  async function loadOlder() {
    if (!nextBefore || loadingMore) return;
    loadingMore = true;
    try {
      const qs = buildQuery(nextBefore);
      const res = await api<LogsBody>(`/logs?${qs}`);
      const existing = new Set(rows.map((r) => r.id));
      const merged = [...rows, ...res.rows.filter((r) => !existing.has(r.id))];
      rows = merged;
      nextBefore = res.next_before;
      scannedOut = res.scanned_out;
    } catch (err) {
      error = err instanceof Error ? err.message : "Failed to load more logs";
    } finally {
      loadingMore = false;
    }
  }

  async function pollLatest() {
    const qs = buildQuery();
    try {
      const res = await api<LogsBody>(qs ? `/logs?${qs}` : "/logs");
      const existing = new Set(rows.map((r) => r.id));
      const fresh = res.rows.filter((r) => !existing.has(r.id));
      if (fresh.length > 0) {
        rows = [...fresh, ...rows].slice(0, 300);
      }
      nowSec = Math.floor(Date.now() / 1000);
    } catch {
      return;
    }
  }

  $effect(() => {
    void q;
    void accountId;
    void account;
    void keyId;
    void key;
    void model;
    void apiFilter;
    void outcome;
    void loadInitial();
  });

  $effect(() => {
    void q;
    void accountId;
    void account;
    void keyId;
    void key;
    void model;
    void apiFilter;
    void outcome;

    if (!live) {
      streamState = "paused";
      return;
    }

    const qs = buildQuery();
    const url = qs ? `/admin/api/logs/stream?${qs}` : "/admin/api/logs/stream";
    let es: EventSource | null = null;
    let stopPoll: (() => void) | null = null;

    const startPolling = () => {
      if (stopPoll) return;
      streamState = "polling";
      stopPoll = pollWhileVisible(4000, pollLatest);
    };

    try {
      es = new EventSource(url, { withCredentials: true });
      es.addEventListener("open", () => {
        streamState = "connected";
        if (stopPoll) {
          stopPoll();
          stopPoll = null;
        }
      });
      es.addEventListener("log", (ev) => {
        try {
          const item = JSON.parse((ev as MessageEvent).data) as LogItem;
          if (!rows.some((r) => r.id === item.id)) {
            rows = [item, ...rows].slice(0, 300);
            nowSec = Math.floor(Date.now() / 1000);
          }
        } catch {
          return;
        }
      });
      es.addEventListener("resync", () => {
        void pollLatest();
      });
      es.addEventListener("error", () => {
        if (es && es.readyState === EventSource.CLOSED) {
          startPolling();
        }
      });
    } catch {
      startPolling();
    }

    return () => {
      es?.close();
      stopPoll?.();
    };
  });

  $effect(() => {
    const onKey = (e: KeyboardEvent) => {
      const target = e.target as HTMLElement | null;
      const inInput =
        target &&
        (target.tagName === "INPUT" ||
          target.tagName === "TEXTAREA" ||
          target.tagName === "SELECT" ||
          target.isContentEditable);

      if (e.key === "/" && !inInput && !e.metaKey && !e.ctrlKey) {
        e.preventDefault();
        searchInputEl?.focus();
        return;
      }

      if (inInput || rows.length === 0) return;

      if (e.key === "ArrowDown" || e.key === "j") {
        e.preventDefault();
        const cur = rows.findIndex((r) => r.id === selectedRequestId);
        const next = cur < 0 ? 0 : Math.min(rows.length - 1, cur + 1);
        onInspectRequest(rows[next].id);
      } else if (e.key === "ArrowUp" || e.key === "k") {
        e.preventDefault();
        const cur = rows.findIndex((r) => r.id === selectedRequestId);
        const prev = cur < 0 ? 0 : Math.max(0, cur - 1);
        onInspectRequest(rows[prev].id);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  });

  function onSearchInput(val: string) {
    searchDraft = val;
    if (searchTimer) clearTimeout(searchTimer);
    searchTimer = setTimeout(() => {
      router.setQuery({ q: val.trim() || null });
    }, 240);
  }

  const activeFilters = $derived(
    [
      accountId ? { k: "account_id", label: `account: ${rows.find((r) => r.account_id === accountId)?.account ?? accountId}` } : null,
      account ? { k: "account", label: `account: ${account}` } : null,
      keyId ? { k: "key_id", label: `key: ${rows.find((r) => r.key_id === keyId)?.key ?? keyId}` } : null,
      key ? { k: "key", label: `key: ${key}` } : null,
      model ? { k: "model", label: `model: ${model}` } : null,
      apiFilter ? { k: "api", label: `api: ${apiFilter}` } : null,
    ].filter((x): x is { k: string; label: string } => x !== null),
  );
</script>

<div class="page">
  <header class="page-head">
    <div>
      <h1 class="page-title">Logs</h1>
      <p class="page-sub">
        {#if streamState === "connected"}
          Streaming live requests
        {:else if streamState === "polling"}
          Refreshing automatically
        {:else}
          Stream paused
        {/if}
      </p>
    </div>

    <div class="toolbar">
      <button
        type="button"
        class="btn"
        onclick={() => (live = !live)}
      >
        <span
          class="dot"
          class:dot-ok={streamState === "connected" || streamState === "polling"}
          class:dot-idle={streamState === "paused"}
        ></span>
        {live ? "Live" : "Paused"}
      </button>
    </div>
  </header>

  <div class="filter-bar">
    <input
      bind:this={searchInputEl}
      type="search"
      class="input search-input"
      placeholder="Filter by model, account, key, or error... (/)"
      value={searchDraft}
      oninput={(e) => onSearchInput((e.currentTarget as HTMLInputElement).value)}
    />

    <div class="seg" role="group" aria-label="Outcome filter">
      <button
        type="button"
        class="seg-btn"
        class:active={outcome === ""}
        onclick={() => router.setQuery({ outcome: null })}
      >
        All
      </button>
      <button
        type="button"
        class="seg-btn"
        class:active={outcome === "limit"}
        onclick={() => router.setQuery({ outcome: "limit" })}
      >
        Limits
      </button>
      <button
        type="button"
        class="seg-btn"
        class:active={outcome === "error"}
        onclick={() => router.setQuery({ outcome: "error" })}
      >
        Errors
      </button>
    </div>
  </div>

  {#if activeFilters.length > 0}
    <div class="chip-row">
      {#each activeFilters as f}
        <button
          type="button"
          class="filter-chip mono"
          onclick={() => router.setQuery({ [f.k]: null })}
        >
          <span>{f.label}</span>
          <span class="chip-x">×</span>
        </button>
      {/each}
      <button
        type="button"
        class="btn-link"
        onclick={() =>
          router.setQuery({ account: null, key: null, model: null, api: null, q: null, outcome: null })}
      >
        Clear all
      </button>
    </div>
  {/if}

  {#if loading && rows.length === 0}
    <p class="muted">Loading...</p>
  {:else if error && rows.length === 0}
    <p class="form-error">{error}</p>
  {:else if rows.length === 0}
    <div class="empty-block">
      <p>
        {scannedOut && nextBefore
          ? "No matches in the recent logs scanned."
          : "No requests match the current filter."}
      </p>
      {#if nextBefore}
        <button type="button" class="btn" disabled={loadingMore} onclick={loadOlder}>
          {loadingMore ? "Loading..." : "Scan older logs"}
        </button>
      {/if}
    </div>
  {:else}
    <table class="tbl tbl-logs">
      <thead>
        <tr>
          <th>Time</th>
          <th>Model</th>
          <th>Account</th>
          <th>Key</th>
          <th class="num">Tokens</th>
          <th class="num">Latency</th>
          <th class="num">Status</th>
        </tr>
      </thead>
      <tbody>
        {#each rows as row (row.id)}
          {@const toks = (row.input ?? 0) + (row.cache_read ?? 0) + (row.cache_write ?? 0) + (row.output ?? 0)}
          <tr
            class="clickable"
            class:selected={selectedRequestId === row.id}
            onclick={() => onInspectRequest(row.id)}
          >
            <td class="mono muted truncate" title={String(row.ts)}>
              {logTime(row.ts, nowSec)}
            </td>
            <td class="mono truncate" title={row.model}>
              {row.model}
            </td>
            <td class="mono truncate" title={row.account ?? "—"}>
              {row.account ?? "—"}
            </td>
            <td class="mono muted truncate" title={row.key ?? "—"}>
              {row.key ?? "—"}
            </td>
            <td class="num mono">
              {toks > 0 ? compact(toks) : "—"}
            </td>
            <td class="num mono muted">
              {duration(row.duration_ms)}
            </td>
            <td class="num mono tone-{row.tone}">
              {row.status}
            </td>
          </tr>
        {/each}
      </tbody>
    </table>

    {#if nextBefore}
      <div class="table-foot">
        <button type="button" class="btn" disabled={loadingMore} onclick={loadOlder}>
          {loadingMore ? "Loading..." : "Load older"}
        </button>
      </div>
    {/if}
  {/if}
</div>
