<script lang="ts">
  import { api, ApiError, pollWhileVisible } from "../api";
  import { ago, remaining, resetText } from "../format";
  import { router } from "../router.svelte";
  import { toast } from "../toast.svelte";
  import type { ActionResult, PaceInfo, QuotaBody, QuotaRefreshResponse } from "../types";
  import BurnLineChart from "../charts/BurnLineChart.svelte";
  import PooledStepChart from "../charts/PooledStepChart.svelte";
  import Select from "../components/Select.svelte";

  interface Props {
    refreshNonce: number;
    onInspectAccount: (name: string) => void;
  }

  let { refreshNonce, onInspectAccount }: Props = $props();

  let data = $state<QuotaBody | null>(null);
  let loading = $state(true);
  let error = $state<string | null>(null);
  let viewMode = $state<"auto" | "curves" | "table">("auto");
  let refreshing = $state(false);
  let refreshingAccount = $state<string | null>(null);

  const selectedProvider = $derived(router.route.params.get("provider") ?? "");
  const selectedWindow = $derived(router.route.params.get("window") ?? "");
  const selectedRange = $derived(router.route.params.get("range") ?? "");

  async function load() {
    const sp = new URLSearchParams();
    if (selectedProvider) sp.set("provider", selectedProvider);
    if (selectedWindow) sp.set("window", selectedWindow);
    if (selectedRange) sp.set("range", selectedRange);
    const qs = sp.toString();
    try {
      data = await api<QuotaBody>(qs ? `/quota?${qs}` : "/quota");
      error = null;
    } catch (err) {
      error = err instanceof Error ? err.message : "Failed to load quota";
    } finally {
      loading = false;
    }
  }

  $effect(() => {
    void refreshNonce;
    void selectedProvider;
    void selectedWindow;
    void selectedRange;
    void load();
    return pollWhileVisible(20_000, load);
  });

  const effectiveMode = $derived.by(() => {
    if (viewMode !== "auto") return viewMode;
    return (data?.accounts.length ?? 0) > 8 ? "table" : "curves";
  });

  function paceText(pace: PaceInfo | null, nowSec: number): { text: string; tone: string } {
    if (!pace) return { text: "—", tone: "muted" };
    if (pace.kind === "stale") return { text: "Stale reading", tone: "muted" };
    if (pace.kind === "full") return { text: "At limit", tone: "tone-bad" };
    if (pace.kind === "unused") return { text: "Idle", tone: "muted" };
    if (pace.kind === "early") return { text: "Too early to project", tone: "muted" };
    if (pace.kind === "runs_out") {
      const rem = pace.runs_out_at ? remaining(pace.runs_out_at - nowSec) : "soon";
      return { text: `Hits limit in ${rem}`, tone: "tone-warn" };
    }
    const proj = pace.projected_used !== null ? `${Math.round(pace.projected_used * 100)}%` : "ok";
    return { text: `On pace for ${proj}`, tone: "muted" };
  }

  async function refreshProvider() {
    if (!data?.selected_provider || refreshing) return;
    refreshing = true;
    try {
      const res = await api<QuotaRefreshResponse>("/quota/refresh", {
        method: "POST",
        body: { provider: data.selected_provider },
      });
      toast.push(res.message, res.warn ? "warn" : "ok");
      await load();
    } catch (err) {
      toast.push(err instanceof ApiError ? err.message : "Quota refresh failed", "bad");
    } finally {
      refreshing = false;
    }
  }

  async function refreshOne(id: string) {
    if (refreshingAccount !== null) return;
    refreshingAccount = id;
    try {
      const res = await api<ActionResult>(`/accounts/${encodeURIComponent(id)}/usage`, {
        method: "POST",
      });
      toast.push(res.message, res.warn ? "warn" : "ok");
      await load();
    } catch (err) {
      toast.push(err instanceof ApiError ? err.message : "Quota refresh failed", "bad");
      await load();
    } finally {
      refreshingAccount = null;
    }
  }
</script>

<div class="page">
  <header class="page-head">
    <div>
      <h1 class="page-title">Quota</h1>
      {#if data?.pool}
        <p class="page-sub">
          <span class="mono">{data.pool.left.toFixed(1)}×</span> left across {data.pool.known}
          {data.pool.known === 1 ? "account" : "accounts"}
          {#if data.pool.unknown > 0}
            — {data.pool.unknown} unread
          {/if}
          {#if data.pool.next_reset && data.pool.next_reset > data.now}
            — next reset in {remaining(data.pool.next_reset - data.now)}
          {/if}
        </p>
      {:else if data && data.providers.length > 0}
        <p class="page-sub">
          {data.accounts.length} {data.accounts.length === 1 ? "account" : "accounts"} — no readings yet
        </p>
      {:else if data && data.providers.length === 0}
        <p class="page-sub">No quota-tracked subscription accounts configured.</p>
      {/if}
    </div>

    {#if data && data.providers.length > 0}
      <div class="toolbar">
        {#if data.providers.length > 1}
          <Select
            ariaLabel="Provider"
            value={data.selected_provider ?? ""}
            options={data.providers.map((p) => ({
              value: p.id,
              label: `${p.title} (${p.count})`,
            }))}
            onchange={(v) => router.setQuery({ provider: v, window: null })}
          />
        {/if}

        {#if data.windows.length > 1}
          <Select
            ariaLabel="Window"
            value={data.selected_window ?? ""}
            options={data.windows.map((w) => ({ value: w.id, label: w.label }))}
            onchange={(v) => router.setQuery({ window: v })}
          />
        {/if}

        <div class="seg" role="group" aria-label="Time range">
          {#each data.ranges as r}
            <button
              type="button"
              class="seg-btn"
              class:active={data.selected_range === r}
              onclick={() => router.setQuery({ range: r })}
            >
              {r}
            </button>
          {/each}
        </div>

        <div class="seg" role="group" aria-label="Account layout">
          <button
            type="button"
            class="seg-btn"
            class:active={effectiveMode === "curves"}
            onclick={() => (viewMode = "curves")}
          >
            Curves
          </button>
          <button
            type="button"
            class="seg-btn"
            class:active={effectiveMode === "table"}
            onclick={() => (viewMode = "table")}
          >
            Table
          </button>
        </div>

        {#if data.can_refresh}
          <button
            type="button"
            class="btn"
            disabled={refreshing}
            onclick={refreshProvider}
          >
            {refreshing ? "Refreshing..." : "Refresh quota"}
          </button>
        {/if}
      </div>
    {/if}
  </header>

  {#if loading && !data}
    <p class="muted">Loading...</p>
  {:else if error && !data}
    <p class="form-error">{error}</p>
  {:else if data && data.providers.length === 0}
    <div class="empty-block">
      <p>Subscription accounts with quota windows appear here.</p>
      <button type="button" class="btn-link" onclick={() => router.go("/accounts")}>
        Manage accounts
      </button>
    </div>
  {:else if data}
    {#if data.pooled && data.pooled.bands.length > 0}
      <section class="sec">
        <div class="sec-head">
          <h2 class="sec-title">Pooled remaining capacity</h2>
          {#if data.since}
            <span class="muted">History since {ago(data.since, data.now)}</span>
          {/if}
        </div>
        <div class="chart-surface">
          <PooledStepChart chart={data.pooled} now={data.now} height={220} />
        </div>
      </section>
    {/if}

    {#if data.accounts.length > 0}
      <section class="sec">
        <div class="sec-head">
          <h2 class="sec-title">Accounts ({data.accounts.length})</h2>
        </div>

        {#if effectiveMode === "curves"}
          <div class="burn-grid">
            {#each data.accounts as acct (acct.id)}
              {@const pace = paceText(acct.pace, data.now)}
              <div class="burn-item">
                <div class="burn-head">
                  <button
                    type="button"
                    class="burn-name mono truncate"
                    title={acct.name}
                    onclick={() => onInspectAccount(acct.id)}
                  >
                    <span class="dot dot-{acct.state.tone}"></span>
                    {acct.name}
                  </button>
                  <span class={pace.tone}>{pace.text}</span>
                </div>

                <div class="burn-windows">
                  {#if acct.windows.length > 0}
                    {#each acct.windows as w}
                      <span class="win-inline">
                        <span class="muted">{w.label}</span>
                        <span class="mono">
                          {w.used !== null ? `${Math.round(w.used * 100)}%` : "—"}
                        </span>
                        {#if w.reset_at}
                          <span class="muted mono">{resetText(w.reset_at, w.passed, data.now)}</span>
                        {/if}
                      </span>
                    {/each}
                  {:else if acct.usage_error}
                    <span class="tone-warn truncate" title={acct.usage_error}>
                      Refresh failed: {acct.usage_error}
                    </span>
                  {:else}
                    <span class="muted">Unread</span>
                  {/if}
                  {#if acct.can_refresh_usage && acct.windows.length === 0}
                    <button
                      type="button"
                      class="btn-link"
                      disabled={refreshingAccount !== null}
                      onclick={() => refreshOne(acct.id)}
                    >
                      {refreshingAccount === acct.id ? "Refreshing..." : "Refresh"}
                    </button>
                  {/if}
                </div>
                {#if acct.windows.length > 0 && acct.usage_error}
                  <p class="tone-warn truncate" title={acct.usage_error}>
                    Last refresh failed: {acct.usage_error}
                  </p>
                {/if}

                <div class="chart-surface chart-compact">
                  <BurnLineChart burn={acct} height={124} />
                </div>
              </div>
            {/each}
          </div>
        {:else}
          <table class="tbl tbl-quota">
            <thead>
              <tr>
                <th>Account</th>
                <th>Status</th>
                <th>Windows</th>
                <th>Pace</th>
                <th class="num">Last read</th>
              </tr>
            </thead>
            <tbody>
              {#each data.accounts as acct (acct.id)}
                {@const pace = paceText(acct.pace, data.now)}
                <tr class="clickable" onclick={() => onInspectAccount(acct.id)}>
                  <td class="mono truncate" title={acct.name}>{acct.name}</td>
                  <td class="truncate">
                    <span class="status-inline">
                      <span class="dot dot-{acct.state.tone}"></span>
                      <span class="truncate">{acct.state.text}</span>
                    </span>
                  </td>
                  <td>
                    <div class="burn-windows tight">
                      {#if acct.windows.length > 0}
                        {#each acct.windows as w}
                          <span class="win-inline">
                            <span class="muted">{w.label}</span>
                            <span class="mono">
                              {w.used !== null ? `${Math.round(w.used * 100)}%` : "—"}
                            </span>
                          </span>
                        {/each}
                      {:else if acct.usage_error}
                        <span class="tone-warn truncate" title={acct.usage_error}>Quota error</span>
                      {:else}
                        <span class="muted">Unread</span>
                      {/if}
                    </div>
                  </td>
                  <td class="truncate">
                    <span class={pace.tone}>{pace.text}</span>
                  </td>
                  <td class="num muted mono">
                    {acct.read_at ? ago(acct.read_at, data.now) : "—"}
                  </td>
                </tr>
              {/each}
            </tbody>
          </table>
        {/if}
      </section>
    {/if}

    {#if data.ledger && data.ledger.rows.length > 0}
      <section class="sec">
        <div class="sec-head">
          <h2 class="sec-title">Unused before reset</h2>
          <span class="muted">Remaining quota just before each window rolled over</span>
        </div>

        <div class="scroll-x">
          <table class="tbl tbl-ledger">
            <thead>
              <tr>
                <th>Account</th>
                {#each data.ledger.heads as head}
                  <th class="num mono">{head}</th>
                {/each}
                <th class="num">Average</th>
              </tr>
            </thead>
            <tbody>
              {#each data.ledger.rows as row (row.id)}
                <tr class="clickable" onclick={() => onInspectAccount(row.id)}>
                  <td class="mono truncate" title={row.name}>{row.name}</td>
                  {#each row.cells as cell}
                    <td class="num mono">
                      {#if cell}
                        {Math.round(cell.left * 100)}%
                      {:else}
                        <span class="muted">—</span>
                      {/if}
                    </td>
                  {/each}
                  <td class="num mono">
                    <strong>{Math.round(row.average * 100)}%</strong>
                  </td>
                </tr>
              {/each}
            </tbody>
          </table>
        </div>
      </section>
    {/if}
  {/if}
</div>
