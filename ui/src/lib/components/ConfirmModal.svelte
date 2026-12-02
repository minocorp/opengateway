<script lang="ts">
  import { Dialog } from "bits-ui";

  interface Props {
    open: boolean;
    title: string;
    message: string;
    confirmLabel: string;
    danger?: boolean;
    busy?: boolean;
    onConfirm: () => void;
    onCancel: () => void;
  }

  let {
    open,
    title,
    message,
    confirmLabel,
    danger = false,
    busy = false,
    onConfirm,
    onCancel,
  }: Props = $props();
</script>

<Dialog.Root {open} onOpenChange={(next) => !next && !busy && onCancel()}>
  <Dialog.Portal>
    <Dialog.Overlay class="modal-overlay" />
    <Dialog.Content class="modal-panel modal-sm">
      <Dialog.Title class="modal-title">{title}</Dialog.Title>
      <p class="modal-desc">{message}</p>
      <div class="modal-actions">
        <button type="button" class="btn" disabled={busy} onclick={onCancel}>
          Cancel
        </button>
        <button
          type="button"
          class="btn"
          class:btn-danger={danger}
          class:btn-primary={!danger}
          disabled={busy}
          onclick={onConfirm}
        >
          {busy ? "Working..." : confirmLabel}
        </button>
      </div>
    </Dialog.Content>
  </Dialog.Portal>
</Dialog.Root>
