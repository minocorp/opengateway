<script lang="ts">
  import { api, pollWhileVisible } from "../api";
  import { compact, count, duration, percent } from "../format";
  import { router } from "../router.svelte";
  import type { BreakdownRow, TrafficBody } from "../types";
  import HeatmapChart from "../charts/HeatmapChart.svelte";
  import LatencyBandChart from "../charts/LatencyBandChart.svelte";
  import TokenAreaChart from "../charts/TokenAreaChart.svelte";
  import Select from "../components/Select.svelte";

  interface Props {
    refreshNonce: number;
  }

  let { refreshNonce }: Props = $props();

  let data = $state<TrafficBody | null>(null);
  let loading = $state(true);
  let error = $state<string | null>(null);
  let sortKey = $state<"requests" | "tokens" | "cache" | "p50" | "errors">("requests");
  let sortDir = $state<"desc" | "asc">("desc");

  const range = $derived(router.route.params.get("range") ?? "24h");
  const by = $derived(router.route.params.get("by") ?? "model");

  const BY_LABELS: Record<string, string> = {
    model: "Model",
    account: "Account",
    key: "Key",
    outcome: "Outcome",
  };

  async function load() {
    try {
      data = await api<TrafficBody>(
        `/traffic?range=${encodeURIComponent(range)}&by=${encodeURIComponent(by)}`,
      );
      error = null;
    } catch (err) {
      error = err instanceof Error ? err.message : "Failed to load traffic";
    } finally {
      loading = false;
    }
  }

  $effect(() => {
    void refreshNonce;
    void range;
    void by;
    void load();
    return pollWhileVisible(20_000, load);
  });

  function toggleSort(key: typeof sortKey) {
    if (sortKey === key) {
      sortDir = sortDir === "desc" ? "asc" : "desc";
    } else {
      sortKey = key;
      sortDir = "desc";
    }
  }

  const sortedBreakdown = $derived.by(() => {
    const rows = [...(data?.breakdown ?? [])];
    const dir = sortDir === "desc" ? -1 : 1;
    const metric = (r: BreakdownRow): number => {
      if (sortKey === "requests") return r.requests;
      if (sortKey === "tokens") return r.input + r.output;
      if (sortKey === "cache") return r.cache_ratio ?? -1;
      if (sortKey === "p50") return r.p50_ms ?? -1;
      return r.errors + r.limits;
    };
    rows.sort((a, b) => (metric(a) - metric(b)) * dir);
    return rows;
  });

  function drillDown(row: BreakdownRow) {
    if (!data) return;
    if (data.by === "model") router.go("/logs", { model: row.name });
    else if (data.by === "account" && row.name !== "(not sent)") {
      if (row.id) router.go("/logs", { account_id: row.id });
      else router.go("/logs", { account: row.name });
    } else if (data.by === "key" && row.name !== "(no key)") {
      if (row.id) router.go("/logs", { key_id: row.id });
      else router.go("/logs", { key: row.name });
    } else if (data.by === "outcome") {
      if (row.name === "limit" || row.name === "error") router.go("/logs", { outcome: row.name });
      else router.go("/logs");
    }
  }

  const totalTokens = $derived(
    data
      ? data.totals.uncached +
          data.totals.cache_read +
          data.totals.cache_write +
          data.totals.output
      : 0,
  );
  const multiDay = $derived(range !== "24h");
</script>

<div class="page">
  <header class="page-head">
    <div>
      <h1 class="page-title">Traffic</h1>
      {#if data}
        <p class="page-sub">
          {count(data.totals.requests)} requests across {data.range} — {data.zone}
        </p>
      {/if}
    </div>

    <div class="toolbar">
      <div class="seg" role="group" aria-label="Range">
        {#each data?.ranges ?? ["24h", "7d", "14d", "30d"] as r}
          <button
            type="button"
            class="seg-btn"
            class:active={range === r}
            onclick={() => router.setQuery({ range: r })}
          >
            {r}
          </button>
        {/each}
      </div>

      <Select
        ariaLabel="Group by"
        value={by}
        options={(data?.bys ?? ["model", "account", "key", "outcome"]).map((b) => ({
          value: b,
          label: `By ${BY_LABELS[b] ?? b}`,
        }))}
        onchange={(v) => router.setQuery({ by: v })}
      />
    </div>
  </header>

  {#if loading && !data}
    <p class="muted">Loading...</p>
  {:else if error && !data}
    <p class="form-error">{error}</p>
  {:else if data && data.empty}
    <div class="empty-block">
      <p>No requests recorded in this range.</p>
    </div>
  {:else if data}
    <section class="sec">
      <div class="metric-strip">
        <div class="metric">
          <span class="metric-label">Requests</span>
          <span class="metric-value mono">{count(data.totals.requests)}</span>
          <span class="metric-meta">
            <span class:tone-warn={data.totals.limits > 0}>{data.totals.limits} limit</span>
            /
            <span class:tone-bad={data.totals.errors > 0}>{data.totals.errors} error</span>
          </span>
        </div>
        <div class="metric">
          <span class="metric-label">Tokens</span>
          <span class="metric-value mono">{compact(totalTokens)}</span>
          <span class="metric-meta mono">{compact(data.totals.output)} output</span>
        </div>
        <div class="metric">
          <span class="metric-label">Cache hit</span>
          <span class="metric-value mono">
            {data.totals.cache_ratio !== null ? percent(data.totals.cache_ratio) : "—"}
          </span>
          <span class="metric-meta mono">{compact(data.totals.cache_read)} read</span>
        </div>
        <div class="metric">
          <span class="metric-label">Latency</span>
          <span class="metric-value mono">{duration(data.totals.p50_ms)}</span>
          <span class="metric-meta mono">p95 {duration(data.totals.p95_ms)}</span>
        </div>
      </div>

      <div class="chart-surface">
        <TokenAreaChart points={data.buckets} height={210} {multiDay} />
      </div>
    </section>

    <section class="sec">
      <div class="sec-head">
        <h2 class="sec-title">Latency percentiles</h2>
      </div>
      <div class="chart-surface">
        <LatencyBandChart buckets={data.buckets} height={190} {multiDay} />
      </div>
    </section>

    <section class="sec">
      <div class="sec-head">
        <h2 class="sec-title">Time of week</h2>
      </div>
      <div class="chart-surface">
        <HeatmapChart grid={data.heatmap} />
      </div>
    </section>

    <section class="sec">
      <div class="sec-head">
        <h2 class="sec-title">Breakdown by {BY_LABELS[data.by] ?? data.by}</h2>
      </div>

      <table class="tbl tbl-breakdown">
        <thead>
          <tr>
            <th>{BY_LABELS[data.by] ?? data.by}</th>
            <th class="num">
              <button type="button" class="th-sort" onclick={() => toggleSort("requests")}>
                Requests
              </button>
            </th>
            <th class="num">
              <button type="button" class="th-sort" onclick={() => toggleSort("tokens")}>
                Tokens
              </button>
            </th>
            <th class="num">
              <button type="button" class="th-sort" onclick={() => toggleSort("cache")}>
                Cache hit
              </button>
            </th>
            <th class="num">
              <button type="button" class="th-sort" onclick={() => toggleSort("p50")}>
                p50 / p95
              </button>
            </th>
            <th class="num">
              <button type="button" class="th-sort" onclick={() => toggleSort("errors")}>
                Issues
              </button>
            </th>
          </tr>
        </thead>
        <tbody>
          {#each sortedBreakdown as row}
            {@const toks = row.input + row.output}
            <tr class="clickable" onclick={() => drillDown(row)}>
              <td class="mono truncate" title={row.deleted ? `${row.name} (removed)` : row.name}>
                <div class="share-cell">
                  <span class="truncate" class:muted={row.deleted}>
                    {row.name}{#if row.deleted} (removed){/if}
                  </span>
                  <span class="share-bar" style="width: {Math.max(2, Math.round(row.share * 100))}%"></span>
                </div>
              </td>
              <td class="num mono">{count(row.requests)}</td>
              <td class="num mono">{compact(toks)}</td>
              <td class="num mono">
                {row.cache_ratio !== null ? percent(row.cache_ratio) : "—"}
              </td>
              <td class="num mono">
                {duration(row.p50_ms)} <span class="muted">/ {duration(row.p95_ms)}</span>
              </td>
              <td class="num mono">
                {#if row.limits === 0 && row.errors === 0}
                  <span class="muted">—</span>
                {:else}
                  <span class:tone-warn={row.limits > 0}>{row.limits}L</span>
                  <span class="muted"> </span>
                  <span class:tone-bad={row.errors > 0}>{row.errors}E</span>
                {/if}
              </td>
            </tr>
          {/each}
        </tbody>
      </table>
    </section>
  {/if}
</div>
