<script lang="ts">
  import { api, pollWhileVisible } from "../api";
  import { count, resetText } from "../format";
  import { router } from "../router.svelte";
  import type { AccountSummary, AccountsBody } from "../types";
  import Select from "../components/Select.svelte";

  interface Props {
    refreshNonce: number;
    selectedId: string | null;
    onOpenAddAccount: () => void;
    onInspectAccount: (id: string) => void;
  }

  let { refreshNonce, selectedId, onOpenAddAccount, onInspectAccount }: Props = $props();

  let data = $state<AccountsBody | null>(null);
  let loading = $state(true);
  let error = $state<string | null>(null);
  let search = $state("");

  const providerFilter = $derived(router.route.params.get("provider") ?? "");
  const sortMode = $derived(router.route.params.get("sort") ?? "order");

  async function load() {
    try {
      data = await api<AccountsBody>("/accounts");
      error = null;
    } catch (err) {
      error = err instanceof Error ? err.message : "Failed to load accounts";
    } finally {
      loading = false;
    }
  }

  $effect(() => {
    void refreshNonce;
    void load();
    return pollWhileVisible(15_000, load);
  });

  const providerOptions = $derived.by(() => {
    const counts = new Map<string, { title: string; count: number }>();
    for (const a of data?.accounts ?? []) {
      const entry = counts.get(a.provider);
      if (entry) entry.count += 1;
      else counts.set(a.provider, { title: a.provider_title, count: 1 });
    }
    const opts = [{ value: "", label: `All providers (${data?.accounts.length ?? 0})` }];
    for (const [id, info] of counts) {
      opts.push({ value: id, label: `${info.title} (${info.count})` });
    }
    return opts;
  });

  function peakUsed(a: AccountSummary): number {
    let max = -1;
    for (const w of a.windows) {
      if (w.used !== null && w.used > max) max = w.used;
    }
    return max;
  }

  function issueRank(a: AccountSummary): number {
    if (a.state.tone === "bad") return 0;
    if (a.state.tone === "warn") return 1;
    if (a.state.tone === "idle") return 2;
    return 3;
  }

  const filtered = $derived.by(() => {
    let list = [...(data?.accounts ?? [])];
    if (providerFilter) {
      list = list.filter((a) => a.provider === providerFilter);
    }
    const q = search.trim().toLowerCase();
    if (q) {
      list = list.filter(
        (a) =>
          a.name.toLowerCase().includes(q) ||
          a.provider_title.toLowerCase().includes(q) ||
          a.kind.toLowerCase().includes(q) ||
          a.state.text.toLowerCase().includes(q),
      );
    }
    if (sortMode === "tightest") {
      list.sort((a, b) => peakUsed(b) - peakUsed(a));
    } else if (sortMode === "issues") {
      list.sort((a, b) => issueRank(a) - issueRank(b) || peakUsed(b) - peakUsed(a));
    } else if (sortMode === "active") {
      list.sort((a, b) => b.requests_24h - a.requests_24h);
    }
    return list;
  });

  function billingLabel(billing: string): string {
    if (billing === "subscription") return "sub";
    if (billing === "pay_as_you_go") return "API";
    return billing;
  }

  const readyCount = $derived(
    (data?.accounts ?? []).filter((a) => a.state.tone === "ok").length,
  );
</script>

<div class="page">
  <header class="page-head">
    <div>
      <h1 class="page-title">Accounts</h1>
      {#if data}
        <p class="page-sub">
          {readyCount} of {data.accounts.length} ready
        </p>
      {/if}
    </div>

    <div class="toolbar">
      <button type="button" class="btn btn-primary" onclick={onOpenAddAccount}>
        Add account
      </button>
    </div>
  </header>

  {#if loading && !data}
    <p class="muted">Loading...</p>
  {:else if error && !data}
    <p class="form-error">{error}</p>
  {:else if data && data.accounts.length === 0}
    <div class="empty-block">
      <p>No upstream accounts configured yet.</p>
      <button type="button" class="btn btn-primary" onclick={onOpenAddAccount}>
        Add account
      </button>
    </div>
  {:else if data}
    <div class="filter-bar">
      <input
        type="search"
        class="input search-input"
        placeholder="Search accounts..."
        bind:value={search}
      />

      {#if providerOptions.length > 2}
        <Select
          ariaLabel="Filter by provider"
          value={providerFilter}
          options={providerOptions}
          onchange={(v) => router.setQuery({ provider: v || null })}
        />
      {/if}

      <Select
        ariaLabel="Sort accounts"
        value={sortMode}
        options={[
          { value: "order", label: "Routing order" },
          { value: "tightest", label: "Tightest quota" },
          { value: "issues", label: "Issues first" },
          { value: "active", label: "Most active" },
        ]}
        onchange={(v) => router.setQuery({ sort: v === "order" ? null : v })}
      />
    </div>

    {#if filtered.length === 0}
      <div class="empty-block">
        <p>No accounts match this filter.</p>
      </div>
    {:else}
      <table class="tbl tbl-accounts">
        <thead>
          <tr>
            <th>Account</th>
            <th>Provider</th>
            <th>Status</th>
            <th>Quota</th>
            <th class="num">24h req</th>
            <th class="num">Models</th>
          </tr>
        </thead>
        <tbody>
          {#each filtered as acct (acct.id)}
            {@const tightest = acct.windows.reduce(
              (best, w) =>
                best === null || (w.used ?? -1) > (best.used ?? -1) ? w : best,
              acct.windows[0] ?? null,
            )}
            <tr
              class="clickable"
              class:selected={selectedId === acct.id}
              onclick={() => onInspectAccount(acct.id)}
            >
              <td class="mono truncate" title={acct.name}>
                <span class="cell-primary">{acct.name}</span>
              </td>
              <td class="truncate" title={`${acct.provider_title} — ${acct.kind}`}>
                <span>{acct.provider_title}</span>
                <span class="muted"> {billingLabel(acct.billing)}</span>
              </td>
              <td class="truncate" title={acct.state.text}>
                <span class="status-inline">
                  <span class="dot dot-{acct.state.tone}"></span>
                  <span class="truncate">{acct.state.text}</span>
                </span>
              </td>
              <td>
                {#if tightest && tightest.used !== null}
                  {@const pct = Math.max(0, Math.min(100, Math.round(tightest.used * 100)))}
                  <div class="inline-bar">
                    <span class="bar-track bar-sm">
                      <span class="bar-fill bar-{tightest.tone}" style="width: {pct}%"></span>
                    </span>
                    <span class="mono">{pct}%</span>
                    {#if tightest.reset_at}
                      <span class="muted mono truncate">
                        {resetText(tightest.reset_at, tightest.passed, data.now)}
                      </span>
                    {/if}
                  </div>
                {:else if acct.quota_source !== "none" && acct.usage_error}
                  <span class="tone-warn truncate" title={acct.usage_error}>Quota error</span>
                {:else if acct.quota_source !== "none"}
                  <span class="muted">Unread</span>
                {:else}
                  <span class="muted">—</span>
                {/if}
              </td>
              <td class="num mono">{count(acct.requests_24h)}</td>
              <td class="num mono muted">{acct.models_count}</td>
            </tr>
          {/each}
        </tbody>
      </table>
    {/if}
  {/if}
</div>
