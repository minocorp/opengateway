<script lang="ts">
  import { api, pollWhileVisible } from "../api";
  import { compact, count, duration, percent, remaining } from "../format";
  import { router } from "../router.svelte";
  import type { AttentionItem, OverviewBody } from "../types";
  import TokenAreaChart from "../charts/TokenAreaChart.svelte";

  interface Props {
    refreshNonce: number;
    onOpenAddAccount: () => void;
    onOpenCreateKey: () => void;
    onInspectAccount: (name: string) => void;
  }

  let { refreshNonce, onOpenAddAccount, onOpenCreateKey, onInspectAccount }: Props = $props();

  let data = $state<OverviewBody | null>(null);
  let loading = $state(true);
  let error = $state<string | null>(null);
  let showAllProviders = $state(false);

  async function load() {
    try {
      data = await api<OverviewBody>("/overview");
      error = null;
    } catch (err) {
      error = err instanceof Error ? err.message : "Failed to load overview";
    } finally {
      loading = false;
    }
  }

  $effect(() => {
    void refreshNonce;
    void load();
    return pollWhileVisible(15_000, load);
  });

  function handleAttention(item: AttentionItem) {
    if (item.kind === "account") {
      onInspectAccount(item.target);
    } else if (item.kind === "logs_errors") {
      router.go("/logs", { outcome: "error" });
    } else if (item.kind === "models") {
      router.go("/models", item.target ? { q: item.target } : undefined);
    }
  }

  const totalTokens = $derived(
    data
      ? data.summary.uncached +
          data.summary.cache_read +
          data.summary.cache_write +
          data.summary.output
      : 0,
  );

  const visibleProviders = $derived(
    data ? (showAllProviders ? data.providers : data.providers.slice(0, 5)) : [],
  );
</script>

<div class="page">
  <header class="page-head">
    <div>
      <h1 class="page-title">Overview</h1>
      {#if data}
        <p class="page-sub">
          {data.accounts_ready} of {data.accounts_total} accounts ready
          {#if data.summary.requests_1h > 0}
            — {count(data.summary.requests_1h)} requests in the last hour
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
    {#if data.accounts_total === 0 || data.keys_total === 0}
      <section class="onboard">
        <div class="onboard-step" class:done={data.accounts_total > 0}>
          <div>
            <div class="onboard-title">1. Connect an upstream account</div>
            <p class="muted">
              {data.accounts_total > 0
                ? `${data.accounts_total} account connected.`
                : "Add a Claude, Codex, OpenAI, or compatible account to start routing."}
            </p>
          </div>
          {#if data.accounts_total === 0}
            <button type="button" class="btn btn-primary" onclick={onOpenAddAccount}>
              Add account
            </button>
          {/if}
        </div>
        <div class="onboard-step" class:done={data.keys_total > 0}>
          <div>
            <div class="onboard-title">2. Issue a client key</div>
            <p class="muted">
              {data.keys_total > 0
                ? `${data.keys_total} client key issued.`
                : "Create a key to point Claude Code, Codex, or other clients at OpenGateway."}
            </p>
          </div>
          {#if data.keys_total === 0}
            <button type="button" class="btn btn-primary" onclick={onOpenCreateKey}>
              Create key
            </button>
          {/if}
        </div>
      </section>
    {/if}

    {#if data.attention.length > 0}
      <section class="sec">
        <div class="attention-list">
          {#each data.attention as item}
            <div class="attention-row attention-{item.tone}">
              <span class="dot dot-{item.tone}"></span>
              <div class="attention-text">
                <span class="attention-title">{item.title}</span>
                <span class="muted">{item.detail}</span>
              </div>
              <button type="button" class="btn-link" onclick={() => handleAttention(item)}>
                {item.action_label}
              </button>
            </div>
          {/each}
        </div>
      </section>
    {/if}

    <section class="sec">
      <div class="sec-head">
        <h2 class="sec-title">Last 24 hours</h2>
        <button type="button" class="btn-link" onclick={() => router.go("/traffic")}>
          Traffic details
        </button>
      </div>

      <div class="metric-strip">
        <div class="metric">
          <span class="metric-label">Requests</span>
          <span class="metric-value mono">{count(data.summary.requests_24h)}</span>
          <span class="metric-meta">
            {#if data.summary.limits_24h > 0 || data.summary.errors_24h > 0}
              <span class:tone-warn={data.summary.limits_24h > 0}>
                {data.summary.limits_24h} limit
              </span>
              /
              <span class:tone-bad={data.summary.errors_24h > 0}>
                {data.summary.errors_24h} error
              </span>
            {:else}
              No limits or errors
            {/if}
          </span>
        </div>
        <div class="metric">
          <span class="metric-label">Tokens</span>
          <span class="metric-value mono">{compact(totalTokens)}</span>
          <span class="metric-meta mono">
            {compact(data.summary.output)} out
          </span>
        </div>
        <div class="metric">
          <span class="metric-label">Cache hit</span>
          <span class="metric-value mono">
            {data.summary.cache_ratio !== null ? percent(data.summary.cache_ratio) : "—"}
          </span>
          <span class="metric-meta mono">
            {compact(data.summary.cache_read)} read
          </span>
        </div>
        <div class="metric">
          <span class="metric-label">Latency</span>
          <span class="metric-value mono">{duration(data.summary.p50_ms)}</span>
          <span class="metric-meta mono">
            p95 {duration(data.summary.p95_ms)}
          </span>
        </div>
      </div>

      <div class="chart-surface">
        <TokenAreaChart points={data.series} height={204} />
      </div>
    </section>

    {#if data.providers.length > 0}
      <section class="sec">
        <div class="sec-head">
          <h2 class="sec-title">Providers</h2>
          <button type="button" class="btn-link" onclick={() => router.go("/quota")}>
            Quota curves
          </button>
        </div>

        <table class="tbl tbl-providers">
          <thead>
            <tr>
              <th>Provider</th>
              <th class="num">Ready</th>
              <th>Peak window</th>
              <th>Next account</th>
            </tr>
          </thead>
          <tbody>
            {#each visibleProviders as p}
              <tr
                class="clickable"
                onclick={() => router.go("/accounts", { provider: p.provider })}
              >
                <td class="truncate" title={p.title}>
                  <span class="cell-primary">{p.title}</span>
                </td>
                <td class="num mono">
                  <span class:tone-bad={p.ready === 0}>{p.ready}</span>
                  <span class="muted">/{p.total}</span>
                </td>
                <td>
                  {#if p.peak_used !== null}
                    {@const pct = Math.max(0, Math.min(100, Math.round(p.peak_used * 100)))}
                    {@const tone = pct >= 95 ? "bad" : pct >= 80 ? "warn" : "ok"}
                    <div class="inline-bar">
                      <span class="bar-track bar-sm">
                        <span class="bar-fill bar-{tone}" style="width: {pct}%"></span>
                      </span>
                      <span class="mono">{pct}%</span>
                      {#if p.peak_label}
                        <span class="muted truncate">{p.peak_label}</span>
                      {/if}
                      {#if p.peak_reset_at && p.peak_reset_at > data.now}
                        <span class="muted mono">
                          in {remaining(p.peak_reset_at - data.now)}
                        </span>
                      {/if}
                    </div>
                  {:else if p.quota_accounts > 0 && p.quota_errors > 0 && p.quota_unread === p.quota_accounts}
                    <span class="tone-warn">Quota error</span>
                  {:else if p.quota_accounts > 0}
                    <span class="muted">Unread</span>
                  {:else if p.provider === "custom"}
                    <span class="muted">Custom endpoint</span>
                  {:else if p.subs_count > 0}
                    <span class="muted">Subscription</span>
                  {:else}
                    <span class="muted">Pay as you go</span>
                  {/if}
                </td>
                <td class="mono truncate" title={p.next_account ?? "—"}>
                  {p.next_account ?? "—"}
                </td>
              </tr>
            {/each}
          </tbody>
        </table>

        {#if data.providers.length > 5}
          <div class="table-foot">
            <button
              type="button"
              class="btn-link"
              onclick={() => (showAllProviders = !showAllProviders)}
            >
              {showAllProviders
                ? "Show fewer"
                : `Show all ${data.providers.length} providers`}
            </button>
          </div>
        {/if}
      </section>
    {/if}

    {#if data.routes.length > 0}
      <section class="sec">
        <div class="sec-head">
          <h2 class="sec-title">Next routing</h2>
          <button type="button" class="btn-link" onclick={() => router.go("/models")}>
            {data.more_routes > 0 ? `All models (+${data.more_routes})` : "All models"}
          </button>
        </div>

        <table class="tbl tbl-routes">
          <thead>
            <tr>
              <th>Model</th>
              <th class="num">24h req</th>
              <th>Next target</th>
            </tr>
          </thead>
          <tbody>
            {#each data.routes as r}
              <tr
                class="clickable"
                onclick={() => {
                  if (r.route.target_id) {
                    onInspectAccount(r.route.target_id);
                  } else {
                    router.go("/models", { q: r.model });
                  }
                }}
              >
                <td class="mono truncate" title={r.model}>{r.model}</td>
                <td class="num mono">{count(r.requests)}</td>
                <td class="truncate" title={r.route.target ?? r.route.message}>
                  {#if r.route.target}
                    <span class="mono">{r.route.target}</span>
                  {:else}
                    <span class:tone-warn={r.route.blocked} class:muted={!r.route.blocked}>
                      {r.route.message}
                    </span>
                  {/if}
                </td>
              </tr>
            {/each}
          </tbody>
        </table>
      </section>
    {/if}
  {/if}
</div>
