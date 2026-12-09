<script lang="ts">
  import { api } from "../api";
  import { count, percent, shortDateTime } from "../format";
  import { router } from "../router.svelte";
  import type { SessionDetail } from "../types";
  import SessionWaterfall from "../charts/SessionWaterfall.svelte";

  interface Props {
    sessionId: string;
    onInspectRequest: (id: number) => void;
  }

  let { sessionId, onInspectRequest }: Props = $props();

  let data = $state<SessionDetail | null>(null);
  let loading = $state(true);
  let error = $state<string | null>(null);

  $effect(() => {
    const id = sessionId;
    let alive = true;
    loading = true;
    error = null;
    api<SessionDetail>(`/sessions/${encodeURIComponent(id)}`)
      .then((res) => {
        if (alive) data = res;
      })
      .catch((err) => {
        if (alive) error = err instanceof Error ? err.message : "Failed to load session";
      })
      .finally(() => {
        if (alive) loading = false;
      });
    return () => {
      alive = false;
    };
  });
</script>

<div class="page">
  <header class="page-head">
    <div>
      <button type="button" class="btn-link crumb" onclick={() => router.go("/logs")}>
        ← Logs
      </button>
      <h1 class="page-title mono">{sessionId.slice(0, 16)}</h1>
      {#if data}
        <p class="page-sub">
          {shortDateTime(data.first_ts)} to {shortDateTime(data.last_ts)}
          {#if data.key}
            — key <span class="mono">{data.key}</span>
          {/if}
        </p>
      {/if}
    </div>
  </header>

  {#if loading && !data}
    <p class="muted">Loading...</p>
  {:else if error && !data}
    <p class="form-error">{error}</p>
  {:else if data}
    <section class="sec">
      <div class="metric-strip">
        <div class="metric">
          <span class="metric-label">Turns</span>
          <span class="metric-value mono">{count(data.requests)}</span>
          <span class="metric-meta">{data.truncated ? "Showing latest 1,000" : "Complete"}</span>
        </div>
        <div class="metric">
          <span class="metric-label">Accounts</span>
          <span class="metric-value mono">{data.accounts.length}</span>
          <span class="metric-meta truncate" title={data.accounts.join(", ")}>
            {data.accounts.join(", ") || "—"}
          </span>
        </div>
        <div class="metric">
          <span class="metric-label">Account switches</span>
          <span class="metric-value mono" class:tone-warn={data.moves > 0}>{data.moves}</span>
          <span class="metric-meta">
            {data.moves === 0 ? "Stayed pinned" : "Mid-session moves"}
          </span>
        </div>
        <div class="metric">
          <span class="metric-label">Cache hit</span>
          <span class="metric-value mono">
            {data.cache_ratio !== null ? percent(data.cache_ratio) : "—"}
          </span>
          <span class="metric-meta">Across input tokens</span>
        </div>
      </div>

      <div class="chart-surface">
        <SessionWaterfall turns={data.turns} onSelectTurn={onInspectRequest} />
      </div>
    </section>
  {/if}
</div>
