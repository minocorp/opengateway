<script lang="ts">
  import { Dialog } from "bits-ui";
  import { api, ApiError } from "../api";
  import type { MethodOption, MethodsBody } from "../types";
  import Select from "./Select.svelte";

  interface Props {
    open: boolean;
    onClose: () => void;
    onCreated: (result: { name: string; loginId: string | null }) => void;
  }

  let { open, onClose, onCreated }: Props = $props();

  let catalog = $state<MethodsBody | null>(null);
  let loading = $state(false);
  let loadError = $state<string | null>(null);

  let selectedProvider = $state("");
  let selectedMethodKey = $state("");
  let name = $state("");
  let nameTouched = $state(false);
  let secret = $state("");
  let baseUrl = $state("");
  let customApi = $state("");
  let customModels = $state("");
  let customHeaders = $state("");
  let busy = $state(false);
  let formError = $state<string | null>(null);

  const currentProvider = $derived(
    catalog?.providers.find((p) => p.provider === selectedProvider) ?? null,
  );

  const currentMethod = $derived<MethodOption | null>(
    currentProvider?.methods.find((m) => m.method === selectedMethodKey) ??
      currentProvider?.methods[0] ??
      null,
  );

  $effect(() => {
    if (!open) return;
    formError = null;
    secret = "";
    baseUrl = "";
    customModels = "";
    customHeaders = "";
    nameTouched = false;
    if (catalog) {
      if (currentMethod) name = currentMethod.default_name;
      return;
    }
    loading = true;
    loadError = null;
    api<MethodsBody>("/accounts/methods")
      .then((res) => {
        catalog = res;
        if (res.providers.length > 0) {
          selectedProvider = res.providers[0].provider;
          const first = res.providers[0].methods[0];
          if (first) {
            selectedMethodKey = first.method;
            name = first.default_name;
          }
        }
        if (res.apis.length > 0) {
          customApi = res.apis[0].id;
        }
      })
      .catch((err) => {
        loadError = err instanceof Error ? err.message : "Failed to load providers";
      })
      .finally(() => {
        loading = false;
      });
  });

  function onProviderChange(next: string) {
    selectedProvider = next;
    const prov = catalog?.providers.find((p) => p.provider === next);
    const first = prov?.methods[0];
    if (first) {
      selectedMethodKey = first.method;
      if (!nameTouched) name = first.default_name;
    }
    formError = null;
  }

  function onMethodChange(next: string) {
    selectedMethodKey = next;
    const m = currentProvider?.methods.find((item) => item.method === next);
    if (m && !nameTouched) {
      name = m.default_name;
    }
    formError = null;
  }

  async function submit(e: SubmitEvent) {
    e.preventDefault();
    if (!currentProvider || !currentMethod) return;
    busy = true;
    formError = null;
    try {
      const payload: Record<string, string> = {
        provider: currentProvider.provider,
        method: currentMethod.method,
        name: name.trim(),
      };
      if (currentMethod.secret_label) {
        payload.secret = secret;
      }
      if (currentMethod.custom) {
        payload.base_url = baseUrl.trim();
        payload.api = customApi;
        payload.models = customModels;
        payload.headers = customHeaders;
      }
      const res = await api<{ name: string; login_id: string | null }>("/accounts", {
        method: "POST",
        body: payload,
      });
      onCreated({ name: res.name, loginId: res.login_id });
    } catch (err) {
      formError = err instanceof ApiError ? err.message : "Could not add account";
    } finally {
      busy = false;
    }
  }
</script>

<Dialog.Root {open} onOpenChange={(next) => !next && !busy && onClose()}>
  <Dialog.Portal>
    <Dialog.Overlay class="modal-overlay" />
    <Dialog.Content class="modal-panel">
      <div class="modal-head">
        <Dialog.Title class="modal-title">Add account</Dialog.Title>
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

      {#if loading}
        <p class="muted">Loading providers...</p>
      {:else if loadError}
        <p class="form-error">{loadError}</p>
      {:else if catalog}
        <form class="modal-form" onsubmit={submit}>
          <div class="field-row">
            <label class="field">
              <span class="field-label">Provider</span>
              <Select
                ariaLabel="Provider"
                value={selectedProvider}
                options={catalog.providers.map((p) => ({ value: p.provider, label: p.title }))}
                onchange={onProviderChange}
                disabled={busy}
              />
            </label>

            {#if currentProvider && currentProvider.methods.length > 1}
              <label class="field">
                <span class="field-label">Method</span>
                <Select
                  ariaLabel="Sign-in method"
                  value={selectedMethodKey}
                  options={currentProvider.methods.map((m) => ({ value: m.method, label: m.label }))}
                  onchange={onMethodChange}
                  disabled={busy}
                />
              </label>
            {/if}
          </div>

          {#if currentMethod?.hint}
            <p class="field-hint">{currentMethod.hint}</p>
          {/if}

          <label class="field">
            <span class="field-label">Account name</span>
            <input
              type="text"
              class="input mono"
              bind:value={name}
              oninput={() => (nameTouched = true)}
              placeholder="work-claude"
              disabled={busy}
              required
            />
          </label>

          {#if currentMethod?.secret_label}
            <label class="field">
              <span class="field-label">{currentMethod.secret_label}</span>
              <input
                type="password"
                class="input mono"
                bind:value={secret}
                placeholder={currentMethod.secret_hint || "Paste credential"}
                disabled={busy}
                required={!currentMethod.custom}
              />
            </label>
          {/if}

          {#if currentMethod?.custom}
            <div class="field-row">
              <label class="field">
                <span class="field-label">Base URL</span>
                <input
                  type="url"
                  class="input mono"
                  bind:value={baseUrl}
                  placeholder="https://api.example.com/v1"
                  disabled={busy}
                  required
                />
              </label>
              <label class="field">
                <span class="field-label">Wire API</span>
                <Select
                  ariaLabel="Wire API"
                  value={customApi}
                  options={catalog.apis.map((a) => ({ value: a.id, label: a.label }))}
                  onchange={(v) => (customApi = v)}
                  disabled={busy}
                />
              </label>
            </div>
            <label class="field">
              <span class="field-label">Models (optional, comma or newline separated)</span>
              <textarea
                class="input mono"
                rows="2"
                bind:value={customModels}
                placeholder="Leave blank to query /models"
                disabled={busy}
              ></textarea>
            </label>
            <label class="field">
              <span class="field-label">Extra headers (optional, Name: value per line)</span>
              <textarea
                class="input mono"
                rows="2"
                bind:value={customHeaders}
                placeholder="X-Custom-Header: value"
                disabled={busy}
              ></textarea>
            </label>
          {/if}

          {#if formError}
            <p class="form-error">{formError}</p>
          {/if}

          <div class="modal-actions">
            <button type="button" class="btn" disabled={busy} onclick={onClose}>
              Cancel
            </button>
            <button type="submit" class="btn btn-primary" disabled={busy || !name.trim()}>
              {busy
                ? "Adding..."
                : currentMethod?.flow
                  ? "Add and sign in"
                  : "Add account"}
            </button>
          </div>
        </form>
      {/if}
    </Dialog.Content>
  </Dialog.Portal>
</Dialog.Root>
