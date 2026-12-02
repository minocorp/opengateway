<script lang="ts">
  import { Dialog } from "bits-ui";
  import { api, ApiError } from "../api";
  import { copyText } from "../format";
  import { toast } from "../toast.svelte";
  import type { LoginState } from "../types";

  interface Props {
    loginId: string | null;
    onClose: () => void;
    onFinished: (name: string) => void;
    onSwitchId: (nextId: string) => void;
  }

  let { loginId, onClose, onFinished, onSwitchId }: Props = $props();

  let flow = $state<LoginState | null>(null);
  let paste = $state("");
  let busy = $state(false);
  let error = $state<string | null>(null);
  let notifiedDone = $state(false);

  $effect(() => {
    const id = loginId;
    if (!id) {
      flow = null;
      paste = "";
      error = null;
      notifiedDone = false;
      return;
    }
    let alive = true;
    let timer: ReturnType<typeof setInterval> | null = null;

    const load = async () => {
      try {
        const res = await api<LoginState>(`/logins/${encodeURIComponent(id)}`);
        if (!alive) return;
        flow = res;
        error = null;
        if (res.phase === "done" && !notifiedDone) {
          notifiedDone = true;
          if (timer) clearInterval(timer);
          onFinished(res.name);
        } else if (res.phase === "failed") {
          if (timer) clearInterval(timer);
        }
      } catch (err) {
        if (!alive) return;
        error = err instanceof ApiError ? err.message : "Failed to load sign-in state";
        if (timer) clearInterval(timer);
      }
    };

    void load();
    timer = setInterval(load, 1200);
    return () => {
      alive = false;
      if (timer) clearInterval(timer);
    };
  });

  async function submitPaste(e: SubmitEvent) {
    e.preventDefault();
    if (!loginId || !paste.trim()) return;
    busy = true;
    error = null;
    try {
      await api(`/logins/${encodeURIComponent(loginId)}/paste`, {
        method: "POST",
        body: { value: paste.trim() },
      });
      paste = "";
      const next = await api<LoginState>(`/logins/${encodeURIComponent(loginId)}`);
      flow = next;
    } catch (err) {
      error = err instanceof ApiError ? err.message : "Failed to submit code";
    } finally {
      busy = false;
    }
  }

  async function cancelFlow() {
    if (!loginId) return;
    busy = true;
    try {
      await api(`/logins/${encodeURIComponent(loginId)}/cancel`, { method: "POST" });
      toast.push("Sign-in cancelled");
      onClose();
    } catch (err) {
      error = err instanceof ApiError ? err.message : "Failed to cancel";
    } finally {
      busy = false;
    }
  }

  async function retryFlow() {
    if (!loginId) return;
    busy = true;
    error = null;
    try {
      const res = await api<{ login_id: string }>(`/logins/${encodeURIComponent(loginId)}/retry`, {
        method: "POST",
      });
      onSwitchId(res.login_id);
    } catch (err) {
      error = err instanceof ApiError ? err.message : "Failed to restart sign-in";
    } finally {
      busy = false;
    }
  }

  async function copyCode() {
    if (!flow?.code) return;
    if (await copyText(flow.code)) {
      toast.push("Code copied", "ok");
    }
  }
</script>

<Dialog.Root open={loginId !== null} onOpenChange={(next) => !next && onClose()}>
  <Dialog.Portal>
    <Dialog.Overlay class="modal-overlay" />
    <Dialog.Content class="modal-panel">
      <div class="modal-head">
        <Dialog.Title class="modal-title">
          {flow ? `Sign in — ${flow.name}` : "Sign in"}
        </Dialog.Title>
        <Dialog.Close class="btn-icon" aria-label="Close">
          <svg width="14" height="14" viewBox="0 0 14 14" fill="none" aria-hidden="true">
            <path
              d="M3.5 3.5L10.5 10.5M10.5 3.5L3.5 10.5"
              stroke="currentColor"
              stroke-width="1.4"
              stroke-linecap="round"
            />
          </svg>
        </Dialog.Close>
      </div>

      {#if !flow && !error}
        <p class="muted">Starting sign-in flow...</p>
      {:else if flow}
        {#if flow.phase === "done"}
          <div class="callout callout-ok">
            <strong>Signed in.</strong>
            <span>{flow.message ?? "Credentials saved."}</span>
          </div>
          {#if flow.warn}
            <p class="field-hint tone-warn">{flow.message}</p>
          {/if}
          <div class="modal-actions">
            <button type="button" class="btn btn-primary" onclick={onClose}>Done</button>
          </div>
        {:else if flow.phase === "failed"}
          <div class="callout callout-bad">
            <strong>Sign-in failed.</strong>
            <span>{flow.message ?? "The provider rejected or closed the flow."}</span>
          </div>
          <div class="modal-actions">
            <button type="button" class="btn" onclick={onClose}>Close</button>
            <button type="button" class="btn btn-primary" disabled={busy} onclick={retryFlow}>
              Try again
            </button>
          </div>
        {:else}
          <p class="modal-desc">{flow.instruction}</p>

          {#if flow.code}
            <div class="code-strip">
              <code class="mono code-big">{flow.code}</code>
              <button type="button" class="btn" onclick={copyCode}>Copy code</button>
            </div>
          {/if}

          <div class="link-strip">
            <a class="btn btn-primary" href={flow.link} target="_blank" rel="noreferrer noopener">
              Open sign-in page
            </a>
            <button
              type="button"
              class="btn"
              onclick={async () => {
                if (flow && (await copyText(flow.link))) {
                  toast.push("Link copied", "ok");
                }
              }}
            >
              Copy link
            </button>
          </div>

          {#if flow.field}
            <form class="paste-form" onsubmit={submitPaste}>
              <label class="field">
                <span class="field-label">{flow.field}</span>
                <input
                  type="text"
                  class="input mono"
                  bind:value={paste}
                  disabled={busy || flow.sent}
                  placeholder="Paste the redirect URL or code here"
                />
              </label>
              <button
                type="submit"
                class="btn btn-primary"
                disabled={busy || flow.sent || !paste.trim()}
              >
                {flow.sent ? "Finishing..." : "Complete sign-in"}
              </button>
            </form>
          {:else}
            <p class="field-hint">Waiting for confirmation from the provider...</p>
          {/if}

          {#if error}
            <p class="form-error">{error}</p>
          {/if}

          <div class="modal-actions split">
            <button type="button" class="btn btn-danger-ghost" disabled={busy} onclick={cancelFlow}>
              Cancel sign-in
            </button>
            <button type="button" class="btn" onclick={onClose}>
              Keep in background
            </button>
          </div>
        {/if}
      {:else if error}
        <p class="form-error">{error}</p>
        <div class="modal-actions">
          <button type="button" class="btn" onclick={onClose}>Close</button>
        </div>
      {/if}
    </Dialog.Content>
  </Dialog.Portal>
</Dialog.Root>
