<script lang="ts">
  import { api, ApiError } from "../api";

  interface Props {
    hasToken: boolean;
    onSignedIn: () => void;
  }

  let { hasToken, onSignedIn }: Props = $props();

  let token = $state("");
  let busy = $state(false);
  let error = $state<string | null>(null);

  async function submit(e: SubmitEvent) {
    e.preventDefault();
    if (!token.trim()) return;
    busy = true;
    error = null;
    try {
      await api("/auth/login", { method: "POST", body: { token: token.trim() } });
      token = "";
      onSignedIn();
    } catch (err) {
      error = err instanceof ApiError ? err.message : "Failed to sign in";
    } finally {
      busy = false;
    }
  }
</script>

<main class="login-shell">
  <form class="login-box" onsubmit={submit}>
    <div class="login-brand">OpenGateway</div>
    <h1 class="login-title">Sign in</h1>
    <p class="login-hint">
      {#if hasToken}
        Paste the admin token printed by <code class="mono">opengateway admin token</code>.
      {:else}
        No admin token is configured yet. Create one on the server with
        <code class="mono">opengateway admin token</code>, then paste it below.
      {/if}
    </p>

    <label class="field">
      <span class="field-label">Admin token</span>
      <input
        type="password"
        class="input mono"
        autocomplete="current-password"
        placeholder="og_admin_..."
        bind:value={token}
        disabled={busy}
      />
    </label>

    {#if error}
      <p class="form-error">{error}</p>
    {/if}

    <button type="submit" class="btn btn-primary full" disabled={busy || !token.trim()}>
      {busy ? "Signing in..." : "Sign in"}
    </button>
  </form>
</main>
