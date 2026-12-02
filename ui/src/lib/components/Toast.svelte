<script lang="ts">
  import { toast } from "../toast.svelte";
</script>

{#if toast.items.length > 0}
  <div class="toast-stack" role="status" aria-live="polite">
    {#each toast.items as item (item.id)}
      <div class="toast toast-{item.tone}">
        <span>{item.text}</span>
        <button
          type="button"
          class="toast-close"
          aria-label="Dismiss"
          onclick={() => toast.dismiss(item.id)}
        >
          ×
        </button>
      </div>
    {/each}
  </div>
{/if}
