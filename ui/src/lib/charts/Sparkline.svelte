<script lang="ts">
  interface Props {
    values: number[];
    width?: number;
    height?: number;
  }

  let { values, width = 96, height = 22 }: Props = $props();

  const maxVal = $derived(Math.max(1, ...values));
  const step = $derived(values.length > 0 ? width / values.length : width);
  const barW = $derived(Math.max(1.5, step - 1));
</script>

<svg
  class="sparkline"
  {width}
  {height}
  viewBox="0 0 {width} {height}"
  aria-hidden="true"
>
  {#each values as v, i}
    {@const h = v > 0 ? Math.max(2, (v / maxVal) * (height - 2)) : 1}
    <rect
      x={i * step}
      y={height - h}
      width={barW}
      height={h}
      rx="0.5"
      fill={v > 0 ? "var(--d-1)" : "var(--border-strong)"}
      fill-opacity={v > 0 ? 0.72 : 0.45}
    />
  {/each}
</svg>
