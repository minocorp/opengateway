<script lang="ts">
  import { Dialog } from "bits-ui";
  import type { Snippet } from "svelte";

  interface Props {
    open: boolean;
    title: string;
    subtitle?: string;
    onClose: () => void;
    headerActions?: Snippet;
    children: Snippet;
  }

  let { open, title, subtitle, onClose, headerActions, children }: Props = $props();

  function onOpenChange(next: boolean) {
    if (!next) onClose();
  }
</script>

<Dialog.Root {open} {onOpenChange}>
  <Dialog.Portal>
    <Dialog.Overlay class="drawer-overlay" />
    <Dialog.Content class="drawer-panel">
      <div class="drawer-head">
        <div class="drawer-titles">
          <Dialog.Title class="drawer-title truncate" {title}>{title}</Dialog.Title>
          {#if subtitle}
            <div class="drawer-sub truncate" title={subtitle}>{subtitle}</div>
          {/if}
        </div>
        <div class="drawer-head-right">
          {#if headerActions}
            {@render headerActions()}
          {/if}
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
      </div>
      <div class="drawer-body">
        {@render children()}
      </div>
    </Dialog.Content>
  </Dialog.Portal>
</Dialog.Root>
