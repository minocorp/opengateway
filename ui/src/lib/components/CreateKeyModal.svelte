<script lang="ts">
  import { Dialog } from "bits-ui";
  import { api, ApiError } from "../api";
  import { copyText } from "../format";
  import { toast } from "../toast.svelte";
  import type { IssuedKeyBody } from "../types";

  interface Props {
    open: boolean;
    onClose: () => void;
    onCreated: () => void;
  }

  let { open, onClose, onCreated }: Props = $props();

  let name = $state("");
  let url = $state("");
  let busy = $state(false);
  let error = $state<string | null>(null);
  let issued = $state<IssuedKeyBody | null>(null);
  let activeSnippet = $state(0);

  $effect(() => {
    if (open && !issued) {
      name = "";
      url = window.location.origin;
      error = null;
      activeSnippet = 0;
    }
  });

  async function submit(e: SubmitEvent) {
    e.preventDefault();
    if (!name.trim() || !url.trim()) return;
    busy = true;
    error = null;
    try {
      const res = await api<IssuedKeyBody>("/keys", {
        method: "POST",
        body: { name: name.trim(), url: url.trim() },
      });
      issued = res;
      activeSnippet = 0;
      onCreated();
    } catch (err) {
      error = err instanceof ApiError ? err.message : "Could not create key";
    } finally {
      busy = false;
    }
  }

  async function finishIssued() {
    const cur = issued;
    if (cur) {
      try {
        await api(`/keys/issued/${encodeURIComponent(cur.id)}/done`, { method: "POST" });
      } catch {
        issued = null;
      }
    }
    issued = null;
    name = "";
    onClose();
  }

  async function copy(text: string, label: string) {
    if (await copyText(text)) {
      toast.push(`${label} copied`, "ok");
    }
  }
</script>

<Dialog.Root
  {open}
  onOpenChange={(next) => {
    if (!next && !issued && !busy) onClose();
  }}
>
  <Dialog.Portal>
    <Dialog.Overlay class="modal-overlay" />
    <Dialog.Content
      class="modal-panel"
      escapeKeydownBehavior={issued ? "ignore" : "close"}
      interactOutsideBehavior={issued ? "ignore" : "close"}
    >
      {#if !issued}
        <div class="modal-head">
          <Dialog.Title class="modal-title">Create key</Dialog.Title>
          <Dialog.Close class="btn-icon" aria-label="Close" disabled={busy}>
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

        <form class="modal-form" onsubmit={submit}>
          <label class="field">
            <span class="field-label">Key name</span>
            <input
              type="text"
              class="input mono"
              bind:value={name}
              placeholder="laptop-claude"
              disabled={busy}
              required
            />
          </label>
          <label class="field">
            <span class="field-label">Gateway URL</span>
            <input
              type="url"
              class="input mono"
              bind:value={url}
              placeholder="http://localhost:8787"
              disabled={busy}
              required
            />
          </label>
          <p class="field-hint">
            Address clients use to reach OpenGateway for setup snippets. The secret is shown once.
          </p>
          {#if error}
            <p class="form-error">{error}</p>
          {/if}
          <div class="modal-actions">
            <button type="button" class="btn" disabled={busy} onclick={onClose}>
              Cancel
            </button>
            <button type="submit" class="btn btn-primary" disabled={busy || !name.trim() || !url.trim()}>
              {busy ? "Creating..." : "Create key"}
            </button>
          </div>
        </form>
      {:else}
        <div class="modal-head">
          <Dialog.Title class="modal-title">Save your key — {issued.name}</Dialog.Title>
        </div>
        <p class="modal-desc">
          This key will not be shown again once you close this dialog.
        </p>

        <div class="code-strip">
          <code class="mono key-secret">{issued.key}</code>
          <button
            type="button"
            class="btn btn-primary"
            onclick={() => issued && copy(issued.key, "Key")}
          >
            Copy
          </button>
        </div>

        {#if issued.snippets.length > 0}
          <div class="snippet-tabs">
            {#each issued.snippets as snip, idx}
              <button
                type="button"
                class="seg-btn"
                class:active={activeSnippet === idx}
                onclick={() => (activeSnippet = idx)}
              >
                {snip.client}
              </button>
            {/each}
          </div>

          {@const chosen = issued.snippets[activeSnippet]}
          {#if chosen}
            <div class="snippet-parts">
              {#each chosen.parts as part}
                <div class="snippet-block">
                  <div class="snippet-head">
                    <span class="mono muted">{part.place}</span>
                    <button
                      type="button"
                      class="btn-link"
                      onclick={() => copy(part.body, part.place)}
                    >
                      Copy
                    </button>
                  </div>
                  <pre class="code-pre mono">{part.body}</pre>
                </div>
              {/each}
            </div>
          {/if}
        {/if}

        <div class="modal-actions">
          <button type="button" class="btn btn-primary" onclick={finishIssued}>
            I saved this key
          </button>
        </div>
      {/if}
    </Dialog.Content>
  </Dialog.Portal>
</Dialog.Root>
