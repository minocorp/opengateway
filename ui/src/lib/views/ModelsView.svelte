<script lang="ts">
  import { api, ApiError } from "../api";
  import { compact, count } from "../format";
  import { router } from "../router.svelte";
  import { toast } from "../toast.svelte";
  import type { ModelRow, ModelsBody, RouteInfo } from "../types";

  interface Props {
    refreshNonce: number;
    onInspectAccount: (name: string) => void;
    onMutated: () => void;
  }

  let { refreshNonce, onInspectAccount, onMutated }: Props = $props();

  let data = $state<ModelsBody | null>(null);
  let loading = $state(true);
  let refreshing = $state(false);
  let error = $state<string | null>(null);
  let billingMode = $state<"auto" | "sub" | "api">("auto");
  let search = $state("");

  $effect(() => {
    const q = router.route.params.get("q");
    if (q !== null) search = q;
  });

  async function load() {
    try {
      data = await api<ModelsBody>("/models");
      error = null;
    } catch (err) {
      error = err instanceof Error ? err.message : "Failed to load models";
    } finally {
      loading = false;
    }
  }

  $effect(() => {
    void refreshNonce;
    void load();
  });

  async function refreshCatalog() {
    refreshing = true;
    try {
      const res = await api<{ updated: number; failed: number }>("/models/refresh", {
        method: "POST",
      });
      if (res.failed > 0) {
        toast.push(
          `Refreshed ${res.updated} accounts, ${res.failed} failed`,
          "warn",
        );
      } else {
        toast.push(`Refreshed catalog from ${res.updated} accounts`, "ok");
      }
      await load();
      onMutated();
    } catch (err) {
      toast.push(err instanceof ApiError ? err.message : "Catalog refresh failed", "bad");
    } finally {
      refreshing = false;
    }
  }

  function routeFor(row: ModelRow): RouteInfo {
    if (billingMode === "sub") return row.next_sub;
    if (billingMode === "api") return row.next_api;
    return row.next_auto;
  }

  const filtered = $derived.by(() => {
    const q = search.trim().toLowerCase();
    const list = data?.rows ?? [];
    if (!q) return list;
    return list.filter(
      (r) =>
        r.id.toLowerCase().includes(q) ||
        r.accounts.some((a) => a.name.toLowerCase().includes(q)),
    );
  });
</script>

<div class="page">
  <header class="page-head">
    <div>
      <h1 class="page-title">Models</h1>
      {#if data}
        <p class="page-sub">{count(data.total)} models across configured accounts</p>
      {/if}
    </div>

    <div class="toolbar">
      <button type="button" class="btn" disabled={refreshing} onclick={refreshCatalog}>
        {refreshing ? "Refreshing..." : "Refresh catalog"}
      </button>
    </div>
  </header>

  {#if loading && !data}
    <p class="muted">Loading...</p>
  {:else if error && !data}
    <p class="form-error">{error}</p>
  {:else if data && data.rows.length === 0}
    <div class="empty-block">
      <p>No models loaded yet. Add an account or refresh the catalog.</p>
      <button type="button" class="btn" disabled={refreshing} onclick={refreshCatalog}>
        Refresh catalog
      </button>
    </div>
  {:else if data}
    <div class="filter-bar">
      <input
        type="search"
        class="input search-input"
        placeholder="Filter models or accounts..."
        bind:value={search}
      />

      <div class="seg" role="group" aria-label="Routing mode">
        <button
          type="button"
          class="seg-btn"
          class:active={billingMode === "auto"}
          onclick={() => (billingMode = "auto")}
        >
          Auto
        </button>
        <button
          type="button"
          class="seg-btn"
          class:active={billingMode === "sub"}
          onclick={() => (billingMode = "sub")}
        >
          :sub
        </button>
        <button
          type="button"
          class="seg-btn"
          class:active={billingMode === "api"}
          onclick={() => (billingMode = "api")}
        >
          :api
        </button>
      </div>
    </div>

    {#if filtered.length === 0}
      <div class="empty-block">
        <p>No models match "{search}".</p>
      </div>
    {:else}
      <table class="tbl tbl-models">
        <thead>
          <tr>
            <th>Model</th>
            <th>Next target</th>
            <th class="num">Context / Out</th>
            <th>Capabilities</th>
            <th class="num">7d req</th>
            <th class="num">Accounts</th>
          </tr>
        </thead>
        <tbody>
          {#each filtered as row (row.id)}
            {@const route = routeFor(row)}
            {@const caps = [
              row.image ? "vision" : null,
              row.fast ? "fast" : null,
              row.efforts.length > 0 ? `effort(${row.efforts.length})` : null,
            ].filter((x): x is string => x !== null)}
            <tr class="clickable" onclick={() => router.go("/logs", { model: row.id })}>
              <td class="mono truncate" title={row.id}>
                <span class="cell-primary">{row.id}</span>
              </td>
              <td class="truncate" title={route.target ?? route.message}>
                {#if route.target}
                  <button
                    type="button"
                    class="btn-link mono"
                    onclick={(e) => {
                      e.stopPropagation();
                      if (route.target) onInspectAccount(route.target);
                    }}
                  >
                    {route.target}
                  </button>
                {:else}
                  <span class:tone-warn={route.blocked} class:muted={!route.blocked}>
                    {route.message}
                  </span>
                {/if}
              </td>
              <td class="num mono muted">
                {row.context ? compact(row.context) : "—"} / {row.max_output ? compact(row.max_output) : "—"}
              </td>
              <td class="muted truncate" title={caps.join(", ")}>
                {caps.join(", ") || "—"}
              </td>
              <td class="num mono">
                {row.requests_7d > 0 ? count(row.requests_7d) : "—"}
              </td>
              <td class="num mono muted" title={row.accounts.map((a) => a.name).join(", ")}>
                {row.accounts.length}
              </td>
            </tr>
          {/each}
        </tbody>
      </table>
    {/if}
  {/if}
</div>
