<script lang="ts">
  import { Dialog } from "bits-ui";
  import { router } from "../router.svelte";
  import { theme } from "../theme.svelte";

  export interface PaletteIndex {
    accounts: { id: string; name: string; provider: string }[];
    models: string[];
    keys: { id: string; name: string }[];
  }

  interface Props {
    open: boolean;
    index: PaletteIndex;
    onClose: () => void;
  }

  let { open, index, onClose }: Props = $props();

  let query = $state("");
  let active = $state(0);

  interface Entry {
    group: string;
    label: string;
    meta?: string;
    run: () => void;
  }

  const allEntries = $derived.by(() => {
    const list: Entry[] = [
      { group: "Pages", label: "Overview", run: () => router.go("/overview") },
      { group: "Pages", label: "Quota", run: () => router.go("/quota") },
      { group: "Pages", label: "Traffic", run: () => router.go("/traffic") },
      { group: "Pages", label: "Logs", run: () => router.go("/logs") },
      { group: "Pages", label: "Accounts", run: () => router.go("/accounts") },
      { group: "Pages", label: "Models", run: () => router.go("/models") },
      { group: "Pages", label: "Keys", run: () => router.go("/keys") },
      {
        group: "Appearance",
        label: theme.current === "dark" ? "Switch to light mode" : "Switch to dark mode",
        run: () => theme.toggle(),
      },
    ];
    for (const a of index.accounts) {
      list.push({
        group: "Accounts",
        label: a.name,
        meta: a.provider,
        run: () => router.go(`/accounts/${encodeURIComponent(a.id)}`),
      });
    }
    for (const m of index.models) {
      list.push({
        group: "Models",
        label: m,
        run: () => router.go("/logs", { model: m }),
      });
    }
    for (const k of index.keys) {
      list.push({
        group: "Keys",
        label: k.name,
        run: () => router.go("/logs", { key_id: k.id }),
      });
    }
    return list;
  });

  const filtered = $derived.by(() => {
    const q = query.trim().toLowerCase();
    if (!q) return allEntries.slice(0, 14);
    return allEntries
      .filter(
        (e) =>
          e.label.toLowerCase().includes(q) ||
          e.group.toLowerCase().includes(q) ||
          (e.meta?.toLowerCase().includes(q) ?? false),
      )
      .slice(0, 18);
  });

  $effect(() => {
    if (open) {
      query = "";
      active = 0;
    }
  });

  $effect(() => {
    if (active >= filtered.length) {
      active = Math.max(0, filtered.length - 1);
    }
  });

  function choose(entry: Entry) {
    onClose();
    entry.run();
  }

  function onKeyDown(e: KeyboardEvent) {
    if (e.key === "ArrowDown") {
      e.preventDefault();
      if (filtered.length > 0) active = (active + 1) % filtered.length;
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      if (filtered.length > 0) active = (active - 1 + filtered.length) % filtered.length;
    } else if (e.key === "Enter") {
      e.preventDefault();
      const hit = filtered[active];
      if (hit) choose(hit);
    }
  }
</script>

<Dialog.Root {open} onOpenChange={(next) => !next && onClose()}>
  <Dialog.Portal>
    <Dialog.Overlay class="modal-overlay" />
    <Dialog.Content class="palette-panel" onkeydown={onKeyDown}>
      <Dialog.Title class="sr-only">Command palette</Dialog.Title>
      <input
        type="text"
        class="palette-input"
        placeholder="Jump to page, account, model, or key..."
        bind:value={query}
      />
      <div class="palette-list">
        {#if filtered.length === 0}
          <div class="palette-empty">No matches</div>
        {:else}
          {#each filtered as entry, idx}
            <button
              type="button"
              class="palette-row"
              class:active={idx === active}
              onmouseenter={() => (active = idx)}
              onclick={() => choose(entry)}
            >
              <span class="palette-label truncate">{entry.label}</span>
              <span class="palette-meta">{entry.meta ?? entry.group}</span>
            </button>
          {/each}
        {/if}
      </div>
    </Dialog.Content>
  </Dialog.Portal>
</Dialog.Root>
