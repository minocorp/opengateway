<script lang="ts">
  import { api } from "../api";
  import { compact, count, duration, percent, shortDateTime } from "../format";
  import { router } from "../router.svelte";
  import type { RequestDetail } from "../types";
  import Drawer from "./Drawer.svelte";

  interface Props {
    requestId: number | null;
    onClose: () => void;
    onSelectRequest: (id: number) => void;
  }

  let { requestId, onClose, onSelectRequest }: Props = $props();

  let detail = $state<RequestDetail | null>(null);
  let loading = $state(false);
  let error = $state<string | null>(null);

  $effect(() => {
    const id = requestId;
    if (id === null) {
      detail = null;
      return;
    }
    let alive = true;
    loading = true;
    error = null;
    api<RequestDetail>(`/requests/${id}`)
      .then((res) => {
        if (alive) detail = res;
      })
      .catch((err) => {
        if (alive) error = err instanceof Error ? err.message : "Failed to load request";
      })
      .finally(() => {
        if (alive) loading = false;
      });
    return () => {
      alive = false;
    };
  });

  const req = $derived(detail?.request ?? null);
  const inputTotal = $derived(
    req ? (req.input ?? 0) + (req.cache_read ?? 0) + (req.cache_write ?? 0) : 0,
  );
  const cacheHit = $derived(
    req && inputTotal > 0 ? (req.cache_read ?? 0) / inputTotal : null,
  );

  function goSession(id: string) {
    onClose();
    router.go(`/sessions/${encodeURIComponent(id)}`);
  }

  function goAccount(id: string) {
    onClose();
    router.go(`/accounts/${encodeURIComponent(id)}`);
  }
</script>

<Drawer
  open={requestId !== null}
  title={req ? req.model : requestId !== null ? `Request #${requestId}` : "Request"}
  subtitle={req ? `${shortDateTime(req.ts)} — ${req.api}` : undefined}
  {onClose}
>
  {#if loading && !detail}
    <p class="muted">Loading request...</p>
  {:else if error}
    <p class="form-error">{error}</p>
  {:else if detail && req}
    <div class="kv-grid">
      <div class="kv">
        <span class="kv-k">Status</span>
        <span class="kv-v mono tone-{req.tone}">{req.status} {req.reason}</span>
      </div>
      <div class="kv">
        <span class="kv-k">Latency</span>
        <span class="kv-v mono">{duration(req.duration_ms)}</span>
      </div>
      <div class="kv">
        <span class="kv-k">Account</span>
        {#if req.account && req.account_id && !req.account_deleted}
          <button
            type="button"
            class="kv-v mono btn-link align-left"
            onclick={() => req.account_id && goAccount(req.account_id)}
          >
            {req.account}
          </button>
        {:else if req.account}
          <span class="kv-v mono muted">{req.account} (removed)</span>
        {:else}
          <span class="kv-v muted">—</span>
        {/if}
      </div>
      <div class="kv">
        <span class="kv-k">Key</span>
        {#if req.key && req.key_deleted}
          <span class="kv-v mono muted">{req.key} (removed)</span>
        {:else}
          <span class="kv-v mono">{req.key ?? "—"}</span>
        {/if}
      </div>
      <div class="kv">
        <span class="kv-k">API</span>
        <span class="kv-v mono">{req.api}</span>
      </div>
      <div class="kv">
        <span class="kv-k">Session</span>
        {#if req.session}
          <button
            type="button"
            class="kv-v mono btn-link align-left"
            onclick={() => req.session && goSession(req.session)}
          >
            {req.session.slice(0, 12)} ({detail.session_turns.length} turns)
          </button>
        {:else}
          <span class="kv-v muted">—</span>
        {/if}
      </div>
    </div>

    {#if req.error}
      <section class="drawer-sec">
        <h3 class="sec-kicker">{req.tone === "idle" ? "Negotiation" : "Error"}</h3>
        <pre class="code-pre mono tone-{req.tone}">{req.error}</pre>
      </section>
    {/if}

    {#if req.note}
      <section class="drawer-sec">
        <h3 class="sec-kicker">Routing note</h3>
        <p class="body-text">{req.note}</p>
      </section>
    {/if}

    <section class="drawer-sec">
      <div class="sec-head-inline">
        <h3 class="sec-kicker">Tokens</h3>
        {#if cacheHit !== null}
          <span class="muted mono">{percent(cacheHit)} cache hit</span>
        {/if}
      </div>
      <div class="tok-grid">
        <div class="tok-cell">
          <span class="kv-k">Cache read</span>
          <span class="mono">{count(req.cache_read ?? 0)}</span>
        </div>
        <div class="tok-cell">
          <span class="kv-k">Uncached in</span>
          <span class="mono">{count(req.input ?? 0)}</span>
        </div>
        <div class="tok-cell">
          <span class="kv-k">Cache write</span>
          <span class="mono">{count(req.cache_write ?? 0)}</span>
        </div>
        <div class="tok-cell">
          <span class="kv-k">Output</span>
          <span class="mono">{count(req.output ?? 0)}</span>
        </div>
      </div>
    </section>

    {#if detail.neighbours.length > 1}
      <section class="drawer-sec">
        <h3 class="sec-kicker">Nearby requests</h3>
        <div class="mini-list">
          {#each detail.neighbours as n}
            <button
              type="button"
              class="mini-row"
              class:current={n.id === req.id}
              onclick={() => onSelectRequest(n.id)}
            >
              <span class="mono muted">{shortDateTime(n.ts)}</span>
              <span class="mono truncate">{n.model}</span>
              <span class="mono muted">{compact((n.input ?? 0) + (n.cache_read ?? 0) + (n.output ?? 0))}</span>
              <span class="mono tone-{n.tone}">{n.status}</span>
            </button>
          {/each}
        </div>
      </section>
    {/if}
  {/if}
</Drawer>
