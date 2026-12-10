<script lang="ts">
  import { api, ApiError } from "../api";
  import { ago, compact, count, duration, percent, resetText, shortDateTime } from "../format";
  import { router } from "../router.svelte";
  import { toast } from "../toast.svelte";
  import type { AccountDetailBody, ActionResult, CreateAccountResponse } from "../types";
  import BurnLineChart from "../charts/BurnLineChart.svelte";
  import ConfirmModal from "./ConfirmModal.svelte";
  import Drawer from "./Drawer.svelte";

  interface Props {
    accountId: string | null;
    onClose: () => void;
    onMutated: () => void;
    onStartLogin: (loginId: string) => void;
    onInspectRequest: (id: number) => void;
  }

  let { accountId, onClose, onMutated, onStartLogin, onInspectRequest }: Props = $props();

  let detail = $state<AccountDetailBody | null>(null);
  let loading = $state(false);
  let error = $state<string | null>(null);
  let busyAction = $state<string | null>(null);

  let renaming = $state(false);
  let newName = $state("");
  let pastingSecret = $state(false);
  let pastedSecret = $state("");
  let confirmRemove = $state(false);

  async function load(id: string) {
    loading = true;
    error = null;
    try {
      detail = await api<AccountDetailBody>(`/accounts/${encodeURIComponent(id)}`);
    } catch (err) {
      error = err instanceof ApiError ? err.message : "Failed to load account";
    } finally {
      loading = false;
    }
  }

  $effect(() => {
    const id = accountId;
    renaming = false;
    pastingSecret = false;
    pastedSecret = "";
    confirmRemove = false;
    if (!id) {
      detail = null;
      return;
    }
    void load(id);
  });

  async function refreshUsage() {
    if (!detail) return;
    busyAction = "usage";
    try {
      const res = await api<ActionResult>(
        `/accounts/${encodeURIComponent(detail.id)}/usage`,
        { method: "POST" },
      );
      toast.push(res.message, res.warn ? "warn" : "ok");
      await load(detail.id);
      onMutated();
    } catch (err) {
      toast.push(err instanceof ApiError ? err.message : "Quota refresh failed", "bad");
    } finally {
      busyAction = null;
    }
  }

  async function refreshModels() {
    if (!detail) return;
    busyAction = "models";
    try {
      const res = await api<ActionResult>(
        `/accounts/${encodeURIComponent(detail.id)}/models`,
        { method: "POST" },
      );
      toast.push(res.message, res.warn ? "warn" : "ok");
      await load(detail.id);
      onMutated();
    } catch (err) {
      toast.push(err instanceof ApiError ? err.message : "Model refresh failed", "bad");
    } finally {
      busyAction = null;
    }
  }

  async function clearLimits() {
    if (!detail) return;
    busyAction = "unblock";
    try {
      const res = await api<ActionResult>(
        `/accounts/${encodeURIComponent(detail.id)}/unblock`,
        { method: "POST" },
      );
      toast.push(res.message, res.warn ? "warn" : "ok");
      await load(detail.id);
      onMutated();
    } catch (err) {
      toast.push(err instanceof ApiError ? err.message : "Failed to clear limits", "bad");
    } finally {
      busyAction = null;
    }
  }

  async function startSignIn() {
    if (!detail) return;
    if (detail.sign_in_mode === "paste") {
      pastingSecret = true;
      pastedSecret = "";
      return;
    }
    busyAction = "login";
    try {
      const res = await api<CreateAccountResponse>(
        `/accounts/${encodeURIComponent(detail.id)}/login`,
        { method: "POST", body: {} },
      );
      if (res.status === "login") {
        onStartLogin(res.login_id);
      }
    } catch (err) {
      toast.push(err instanceof ApiError ? err.message : "Failed to start sign-in", "bad");
    } finally {
      busyAction = null;
    }
  }

  async function submitSecret(e: SubmitEvent) {
    e.preventDefault();
    if (!detail || !pastedSecret.trim()) return;
    busyAction = "secret";
    try {
      const res = await api<ActionResult>(`/accounts/${encodeURIComponent(detail.id)}/login`, {
        method: "POST",
        body: { secret: pastedSecret.trim() },
      });
      pastingSecret = false;
      pastedSecret = "";
      toast.push(res.message, res.warn ? "warn" : "ok");
      await load(detail.id);
      onMutated();
    } catch (err) {
      toast.push(err instanceof ApiError ? err.message : "Failed to update credential", "bad");
    } finally {
      busyAction = null;
    }
  }

  async function submitRename(e: SubmitEvent) {
    e.preventDefault();
    const target = newName.trim();
    if (!detail || !target || target === detail.name) {
      renaming = false;
      return;
    }
    busyAction = "rename";
    try {
      const res = await api<ActionResult>(
        `/accounts/${encodeURIComponent(detail.id)}/rename`,
        { method: "POST", body: { new_name: target } },
      );
      renaming = false;
      toast.push(res.message, res.warn ? "warn" : "ok");
      await load(detail.id);
      onMutated();
    } catch (err) {
      toast.push(err instanceof ApiError ? err.message : "Rename failed", "bad");
    } finally {
      busyAction = null;
    }
  }

  async function doRemove() {
    if (!detail) return;
    busyAction = "remove";
    try {
      const res = await api<ActionResult>(`/accounts/${encodeURIComponent(detail.id)}`, {
        method: "DELETE",
      });
      confirmRemove = false;
      toast.push(res.message);
      onMutated();
      onClose();
    } catch (err) {
      toast.push(err instanceof ApiError ? err.message : "Failed to remove account", "bad");
    } finally {
      busyAction = null;
    }
  }
</script>

<Drawer
  open={accountId !== null}
  title={detail ? detail.name : "Account"}
  subtitle={detail ? `${detail.provider_title} — ${detail.kind}` : undefined}
  {onClose}
>
  {#if loading && !detail}
    <p class="muted">Loading account...</p>
  {:else if error}
    <p class="form-error">{error}</p>
  {:else if detail}
    <div class="acct-status-bar">
      <div class="status-inline">
        <span class="dot dot-{detail.state.tone}"></span>
        <span>{detail.state.text}</span>
        {#if detail.read_at}
          <span class="muted">Read {ago(detail.read_at, detail.now)}</span>
        {/if}
      </div>

      <div class="action-row">
        {#if detail.sign_in_mode !== "none"}
          <button
            type="button"
            class="btn"
            class:btn-primary={detail.state.can_sign_in}
            disabled={busyAction !== null}
            onclick={startSignIn}
          >
            {detail.sign_in_mode === "paste" ? "Update key" : "Sign in"}
          </button>
        {/if}
        {#if detail.state.can_unblock}
          <button
            type="button"
            class="btn"
            disabled={busyAction !== null}
            onclick={clearLimits}
          >
            {busyAction === "unblock" ? "Clearing..." : "Clear limits"}
          </button>
        {/if}
        {#if detail.can_refresh_usage}
          <button
            type="button"
            class="btn"
            disabled={busyAction !== null}
            onclick={refreshUsage}
          >
            {busyAction === "usage" ? "Refreshing..." : "Refresh quota"}
          </button>
        {/if}
        <button
          type="button"
          class="btn"
          disabled={busyAction !== null}
          onclick={refreshModels}
        >
          {busyAction === "models" ? "Loading..." : "Refresh models"}
        </button>
        <button
          type="button"
          class="btn"
          disabled={busyAction !== null}
          onclick={() => {
            renaming = !renaming;
            newName = detail?.name ?? "";
          }}
        >
          Rename
        </button>
      </div>
    </div>

    {#if renaming}
      <form class="inline-form" onsubmit={submitRename}>
        <input type="text" class="input mono" bind:value={newName} disabled={busyAction !== null} />
        <button type="submit" class="btn btn-primary" disabled={busyAction !== null}>Save</button>
        <button type="button" class="btn" onclick={() => (renaming = false)}>Cancel</button>
      </form>
    {/if}

    {#if pastingSecret}
      <form class="inline-form" onsubmit={submitSecret}>
        <input
          type="password"
          class="input mono"
          placeholder={detail.secret_label ?? "Credential"}
          bind:value={pastedSecret}
          disabled={busyAction !== null}
        />
        <button type="submit" class="btn btn-primary" disabled={busyAction !== null || !pastedSecret.trim()}>
          Save
        </button>
        <button type="button" class="btn" onclick={() => (pastingSecret = false)}>Cancel</button>
      </form>
    {/if}

    {#if detail.windows.length > 0 || detail.quota_source !== "none" || detail.usage_error}
      <section class="drawer-sec">
        <h3 class="sec-kicker">Quota windows</h3>
        {#if detail.usage_error}
          <p class="form-error">
            Last quota refresh failed
            {#if detail.usage_error_at}
              ({ago(detail.usage_error_at, detail.now)})
            {/if}: {detail.usage_error}
          </p>
        {/if}
        {#if detail.windows.length > 0}
          <div class="win-list">
            {#each detail.windows as w}
              <div class="win-item">
                <div class="win-head">
                  <span>{w.label}</span>
                  <span class="mono">
                    {w.used !== null ? `${Math.round(w.used * 100)}% used` : "—"}
                    {#if w.reset_at}
                      <span class="muted"> {resetText(w.reset_at, w.passed, detail.now)}</span>
                    {/if}
                  </span>
                </div>
                <div class="bar-track">
                  <div
                    class="bar-fill bar-{w.tone}"
                    style="width: {Math.max(0, Math.min(100, Math.round((w.used ?? 0) * 100)))}%"
                  ></div>
                </div>
              </div>
            {/each}
          </div>
        {:else if !detail.usage_error}
          <p class="muted">
            {#if detail.can_refresh_usage}
              Unread. Use Refresh quota to read current windows, or send a request through this account.
            {:else}
              Unread. Updates automatically from upstream response headers on the next request.
            {/if}
          </p>
        {/if}
      </section>
    {/if}

    {#each detail.burns as item}
      <section class="drawer-sec">
        <h3 class="sec-kicker">{item.title}</h3>
        <div class="chart-surface">
          <BurnLineChart burn={item.burn} height={124} />
        </div>
      </section>
    {/each}

    <section class="drawer-sec">
      <h3 class="sec-kicker">Activity</h3>
      <div class="kv-grid">
        <div class="kv">
          <span class="kv-k">24h requests</span>
          <span class="kv-v mono">{count(detail.stats.requests_24h)}</span>
        </div>
        <div class="kv">
          <span class="kv-k">24h limits / errors</span>
          <span class="kv-v mono">
            <span class:tone-warn={detail.stats.limits_24h > 0}>{detail.stats.limits_24h}</span>
            /
            <span class:tone-bad={detail.stats.errors_24h > 0}>{detail.stats.errors_24h}</span>
          </span>
        </div>
        <div class="kv">
          <span class="kv-k">p50 / p95</span>
          <span class="kv-v mono">
            {duration(detail.stats.p50_ms)} / {duration(detail.stats.p95_ms)}
          </span>
        </div>
        <div class="kv">
          <span class="kv-k">5h cache hit</span>
          <span class="kv-v mono">
            {detail.stats.cache_ratio_5h !== null ? percent(detail.stats.cache_ratio_5h) : "—"}
          </span>
        </div>
        <div class="kv">
          <span class="kv-k">5h input / output</span>
          <span class="kv-v mono">
            {compact(detail.stats.input_5h)} / {compact(detail.stats.output_5h)}
          </span>
        </div>
      </div>
    </section>

    {#if detail.sessions.length > 0}
      <section class="drawer-sec">
        <h3 class="sec-kicker">Pinned sessions</h3>
        <div class="mini-list">
          {#each detail.sessions as s}
            <button
              type="button"
              class="mini-row"
              onclick={() => {
                onClose();
                router.go(`/sessions/${encodeURIComponent(s.id)}`);
              }}
            >
              <span class="mono">{s.short}</span>
              <span class="mono truncate">{s.model}</span>
              <span class="muted">{ago(s.last_ts, detail.now)}</span>
            </button>
          {/each}
        </div>
      </section>
    {/if}

    {#if detail.errors.length > 0}
      <section class="drawer-sec">
        <h3 class="sec-kicker">Recent errors</h3>
        <div class="mini-list">
          {#each detail.errors as e}
            <button
              type="button"
              class="mini-row"
              onclick={() => onInspectRequest(e.id)}
            >
              <span class="mono muted">{shortDateTime(e.ts)}</span>
              <span class="tone-bad truncate">{e.message}</span>
            </button>
          {/each}
        </div>
      </section>
    {/if}

    {#if detail.models.length > 0}
      <section class="drawer-sec">
        <h3 class="sec-kicker">Models ({detail.models.length})</h3>
        <div class="model-lines mono">
          {#each detail.models as m}
            <button
              type="button"
              class="model-line"
              onclick={() => {
                onClose();
                router.go("/logs", { model: m, account_id: detail?.id });
              }}
            >
              {m}
            </button>
          {/each}
        </div>
      </section>
    {/if}

    <section class="drawer-sec drawer-danger">
      <button
        type="button"
        class="btn btn-danger-ghost"
        disabled={busyAction !== null}
        onclick={() => (confirmRemove = true)}
      >
        Remove account
      </button>
    </section>
  {/if}
</Drawer>

<ConfirmModal
  open={confirmRemove}
  title="Remove account"
  message={`Remove ${detail?.name ?? ""} and delete its stored credentials? Existing request logs are kept.`}
  confirmLabel="Remove account"
  danger
  busy={busyAction === "remove"}
  onConfirm={doRemove}
  onCancel={() => (confirmRemove = false)}
/>
