<script lang="ts">
  import type { SessionTurn } from "../types";
  import { compact, duration, shortTime } from "../format";

  interface Props {
    turns: SessionTurn[];
    onSelectTurn?: (id: number) => void;
  }

  let { turns, onSelectTurn }: Props = $props();

  const maxTokens = $derived(
    Math.max(
      1,
      ...turns.map((t) => t.cache_read + t.cache_write + t.input + t.output),
    ),
  );
</script>

<div class="waterfall">
  {#each turns as turn, idx}
    {@const total = turn.cache_read + turn.cache_write + turn.input + turn.output}
    {@const pctRead = (turn.cache_read / maxTokens) * 100}
    {@const pctUncached = (turn.input / maxTokens) * 100}
    {@const pctWrite = (turn.cache_write / maxTokens) * 100}
    {@const pctOut = (turn.output / maxTokens) * 100}
    {#if turn.moved_from}
      <div class="wf-move">
        Account switched from <span class="mono">{turn.moved_from}</span> to
        <span class="mono">{turn.account ?? "—"}</span>
      </div>
    {/if}
    <button
      type="button"
      class="wf-row"
      onclick={() => onSelectTurn?.(turn.id)}
    >
      <span class="wf-num mono">{idx + 1}</span>
      <span class="wf-time mono">{shortTime(turn.ts)}</span>
      <span class="wf-acct mono truncate" title={turn.account ?? "—"}>{turn.account ?? "—"}</span>
      <span class="wf-bar-track">
        <span class="wf-seg" style="width: {pctRead}%; background: var(--d-1)"></span>
        <span class="wf-seg" style="width: {pctUncached}%; background: var(--d-2)"></span>
        <span class="wf-seg" style="width: {pctWrite}%; background: var(--d-3)"></span>
        <span class="wf-seg" style="width: {pctOut}%; background: var(--d-4)"></span>
      </span>
      <span class="wf-tok mono">{compact(total)}</span>
      <span class="wf-dur mono">{duration(turn.duration_ms)}</span>
      <span class="wf-st mono tone-{turn.tone}">{turn.status}</span>
    </button>
  {/each}
</div>

<div class="chart-legend">
  <span class="legend-item"><i style="background: var(--d-1)"></i>Cache read</span>
  <span class="legend-item"><i style="background: var(--d-2)"></i>Uncached input</span>
  <span class="legend-item"><i style="background: var(--d-3)"></i>Cache write</span>
  <span class="legend-item"><i style="background: var(--d-4)"></i>Output</span>
</div>
