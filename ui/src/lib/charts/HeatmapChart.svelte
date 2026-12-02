<script lang="ts">
  import { count } from "../format";

  interface Props {
    grid: number[][];
  }

  let { grid }: Props = $props();

  const DAYS = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

  let hover = $state<{ d: number; h: number; v: number } | null>(null);

  const maxVal = $derived.by(() => {
    let m = 0;
    for (const row of grid) {
      for (const v of row) {
        if (v > m) m = v;
      }
    }
    return m;
  });

  function cellOpacity(v: number): number {
    if (v <= 0 || maxVal <= 0) return 0;
    return 0.14 + Math.pow(v / maxVal, 0.72) * 0.78;
  }
</script>

<div class="heatmap-wrap">
  <div class="heatmap-grid">
    <div class="hm-corner"></div>
    {#each Array.from({ length: 24 }, (_, h) => h) as h}
      <div class="hm-hour">{h % 3 === 0 ? String(h).padStart(2, "0") : ""}</div>
    {/each}

    {#each DAYS as day, d}
      <div class="hm-day">{day}</div>
      {#each Array.from({ length: 24 }, (_, h) => h) as h}
        {@const val = grid[d]?.[h] ?? 0}
        <button
          type="button"
          class="hm-cell"
          aria-label="{day} {String(h).padStart(2, '0')}:00 {count(val)} requests"
          style={val > 0 ? `background: color-mix(in srgb, var(--d-1) ${Math.round(cellOpacity(val) * 100)}%, transparent)` : ""}
          onpointerenter={() => (hover = { d, h, v: val })}
          onpointerleave={() => (hover = null)}
        ></button>
      {/each}
    {/each}
  </div>

  <div class="hm-foot">
    <span class="muted">
      {#if hover}
        {DAYS[hover.d]} {String(hover.h).padStart(2, "0")}:00–{String((hover.h + 1) % 24).padStart(2, "0")}:00 — {count(hover.v)} requests
      {:else}
        Requests by local weekday and hour
      {/if}
    </span>
    <span class="hm-scale">
      <span class="muted">Less</span>
      {#each [0, 0.25, 0.5, 0.75, 1] as lvl}
        <i
          style={lvl === 0
            ? "background: var(--bg-subtle)"
            : `background: color-mix(in srgb, var(--d-1) ${Math.round((0.14 + lvl * 0.78) * 100)}%, transparent)`}
        ></i>
      {/each}
      <span class="muted">More</span>
    </span>
  </div>
</div>
