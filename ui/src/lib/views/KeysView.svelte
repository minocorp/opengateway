<script lang="ts">
  import { api, ApiError } from "../api";
  import { ago, compact, count } from "../format";
  import { router } from "../router.svelte";
  import { toast } from "../toast.svelte";
  import type { KeysBody } from "../types";
  import Sparkline from "../charts/Sparkline.svelte";
  import ConfirmModal from "../components/ConfirmModal.svelte";

  interface Props {
    refreshNonce: number;
    onOpenCreateKey: () => void;
    onMutated: () => void;
  }

  let { refreshNonce, onOpenCreateKey, onMutated }: Props = $props();

  let data = $state<KeysBody | null>(null);
  let loading = $state(true);
  let error = $state<string | null>(null);
  let revoking = $state<{ id: string; name: string } | null>(null);
  let busy = $state(false);

  async function load() {
    try {
      data = await api<KeysBody>("/keys");
      error = null;
    } catch (err) {
      error = err instanceof Error ? err.message : "Failed to load keys";
    } finally {
      loading = false;
    }
  }

  $effect(() => {
    void refreshNonce;
    void load();
  });

  async function confirmRevoke() {
    if (!revoking) return;
    busy = true;
    try {
      await api(`/keys/${encodeURIComponent(revoking.id)}`, { method: "DELETE" });
      toast.push(`Revoked ${revoking.name}`);
      revoking = null;
      await load();
      onMutated();
    } catch (err) {
      toast.push(err instanceof ApiError ? err.message : "Failed to revoke key", "bad");
    } finally {
      busy = false;
    }
  }
</script>

<div class="page">
  <header class="page-head">
    <div>
      <h1 class="page-title">Keys</h1>
      {#if data}
        <p class="page-sub">
          {data.rows.length} {data.rows.length === 1 ? "client key" : "client keys"}
          {#if data.origin}
            — endpoint <span class="mono">{data.origin}</span>
          {/if}
        </p>
      {/if}
    </div>

    <div class="toolbar">
      <button type="button" class="btn btn-primary" onclick={onOpenCreateKey}>
        Create key
      </button>
    </div>
  </header>

  {#if loading && !data}
    <p class="muted">Loading...</p>
  {:else if error && !data}
    <p class="form-error">{error}</p>
  {:else if data && data.rows.length === 0}
    <div class="empty-block">
      <p>No client keys issued yet.</p>
      <button type="button" class="btn btn-primary" onclick={onOpenCreateKey}>
        Create key
      </button>
    </div>
  {:else if data}
    <table class="tbl tbl-keys">
      <thead>
        <tr>
          <th>Key</th>
          <th>Last used</th>
          <th>30d activity</th>
          <th class="num">30d req</th>
          <th class="num">30d tokens</th>
          <th>Last model</th>
          <th class="num">Action</th>
        </tr>
      </thead>
      <tbody>
        {#each data.rows as row (row.id)}
          <tr class="clickable" onclick={() => router.go("/logs", { key_id: row.id })}>
            <td class="mono truncate" title={row.name}>
              <span class="cell-primary">{row.name}</span>
            </td>
            <td class="truncate">
              {#if row.last_used_at}
                <span class:tone-warn={(row.idle_days ?? 0) >= 30}>
                  {ago(row.last_used_at, data.now)}
                </span>
              {:else}
                <span class="muted">Never</span>
              {/if}
            </td>
            <td>
              <Sparkline values={row.daily} width={88} height={20} />
            </td>
            <td class="num mono">{count(row.requests_30d)}</td>
            <td class="num mono">{compact(row.tokens_30d)}</td>
            <td class="mono muted truncate" title={row.last_model ?? "—"}>
              {row.last_model ?? "—"}
            </td>
            <td class="num">
              <button
                type="button"
                class="btn-link tone-bad"
                onclick={(e) => {
                  e.stopPropagation();
                  revoking = { id: row.id, name: row.name };
                }}
              >
                Revoke
              </button>
            </td>
          </tr>
        {/each}
      </tbody>
    </table>
  {/if}
</div>

<ConfirmModal
  open={revoking !== null}
  title="Revoke client key"
  message={`Revoke ${revoking?.name ?? ""}? Clients using this key will immediately stop authenticating.`}
  confirmLabel="Revoke key"
  danger
  {busy}
  onConfirm={confirmRevoke}
  onCancel={() => (revoking = null)}
/>
