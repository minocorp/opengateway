<script lang="ts">
  import { compact, shortDate, shortTime } from "../format";

  export interface TokenSeriesPoint {
    start: number;
    end: number;
    requests?: number;
    uncached: number;
    cache_read: number;
    cache_write: number;
    output: number;
    limits?: number;
    errors?: number;
  }

  interface Props {
    points: TokenSeriesPoint[];
    height?: number;
    multiDay?: boolean;
  }

  let { points, height = 210, multiDay = false }: Props = $props();

  const W = 940;
  const padL = 48;
  const padR = 14;
  const padT = 14;
  const padB = 26;

  let hoverIdx = $state<number | null>(null);

  const plotW = $derived(W - padL - padR);
  const plotH = $derived(height - padT - padB);

  const totals = $derived(
    points.map((p) => p.cache_read + p.uncached + p.cache_write + p.output),
  );

  const maxVal = $derived.by(() => {
    const m = Math.max(0, ...totals);
    if (m <= 0) return 1000;
    const exp = Math.pow(10, Math.floor(Math.log10(m)));
    const step = m / exp <= 2 ? exp * 0.5 : m / exp <= 5 ? exp : exp * 2;
    return Math.ceil(m / step) * step;
  });

  function xAt(i: number): number {
    if (points.length <= 1) return padL + plotW / 2;
    return padL + (i / (points.length - 1)) * plotW;
  }

  function yAt(v: number): number {
    return padT + plotH - (v / maxVal) * plotH;
  }

  function areaPath(bottom: number[], top: number[]): string {
    if (points.length === 0) return "";
    if (points.length === 1) {
      const x0 = padL;
      const x1 = padL + plotW;
      return `M${x0} ${yAt(top[0]).toFixed(1)} L${x1} ${yAt(top[0]).toFixed(1)} L${x1} ${yAt(bottom[0]).toFixed(1)} L${x0} ${yAt(bottom[0]).toFixed(1)} Z`;
    }
    let d = "";
    for (let i = 0; i < points.length; i++) {
      const cmd = i === 0 ? "M" : "L";
      d += `${cmd}${xAt(i).toFixed(1)} ${yAt(top[i]).toFixed(1)} `;
    }
    for (let i = points.length - 1; i >= 0; i--) {
      d += `L${xAt(i).toFixed(1)} ${yAt(bottom[i]).toFixed(1)} `;
    }
    return `${d}Z`;
  }

  function linePath(vals: number[]): string {
    if (points.length === 0) return "";
    if (points.length === 1) {
      const y = yAt(vals[0]).toFixed(1);
      return `M${padL} ${y} L${padL + plotW} ${y}`;
    }
    return vals
      .map((v, i) => `${i === 0 ? "M" : "L"}${xAt(i).toFixed(1)} ${yAt(v).toFixed(1)}`)
      .join(" ");
  }

  const layers = $derived.by(() => {
    const z = points.map(() => 0);
    const l1 = points.map((p) => p.cache_read);
    const l2 = points.map((p, i) => l1[i] + p.uncached);
    const l3 = points.map((p, i) => l2[i] + p.cache_write);
    const l4 = points.map((p, i) => l3[i] + p.output);
    return { z, l1, l2, l3, l4 };
  });

  const yTicks = $derived([0, 0.25, 0.5, 0.75, 1].map((t) => maxVal * t));

  const xTicks = $derived.by(() => {
    if (points.length === 0) return [] as { x: number; label: string }[];
    const count = Math.min(6, points.length);
    const step = Math.max(1, Math.floor((points.length - 1) / Math.max(1, count - 1)));
    const out: { x: number; label: string }[] = [];
    for (let i = 0; i < points.length; i += step) {
      const p = points[i];
      out.push({
        x: xAt(i),
        label: multiDay ? shortDate(p.start) : shortTime(p.start),
      });
    }
    return out;
  });

  function onPointerMove(e: PointerEvent) {
    if (points.length === 0) return;
    const svg = e.currentTarget as SVGSVGElement;
    const rect = svg.getBoundingClientRect();
    const relX = ((e.clientX - rect.left) / rect.width) * W;
    const clamped = Math.max(padL, Math.min(padL + plotW, relX));
    const idx =
      points.length === 1
        ? 0
        : Math.round(((clamped - padL) / plotW) * (points.length - 1));
    hoverIdx = Math.max(0, Math.min(points.length - 1, idx));
  }

  const hovered = $derived(hoverIdx !== null ? points[hoverIdx] : null);
  const hoverPct = $derived(
    hoverIdx !== null ? ((xAt(hoverIdx) / W) * 100) : 0,
  );
</script>

<div class="chart-wrap">
  <svg
    class="chart-svg"
    viewBox="0 0 {W} {height}"
    preserveAspectRatio="none"
    style="height: {height}px"
    role="img"
    aria-label="Token composition over time"
    onpointermove={onPointerMove}
    onpointerleave={() => (hoverIdx = null)}
  >
    {#each yTicks as val}
      {@const y = yAt(val)}
      <line x1={padL} y1={y} x2={W - padR} y2={y} class="grid-line" />
      <text x={padL - 8} y={y + 3.5} text-anchor="end" class="axis-label">
        {val === 0 ? "0" : compact(val)}
      </text>
    {/each}

    {#if points.length > 0}
      <path d={areaPath(layers.z, layers.l1)} fill="var(--d-1)" fill-opacity="0.16" />
      <path d={areaPath(layers.l1, layers.l2)} fill="var(--d-2)" fill-opacity="0.14" />
      <path d={areaPath(layers.l2, layers.l3)} fill="var(--d-3)" fill-opacity="0.22" />
      <path d={areaPath(layers.l3, layers.l4)} fill="var(--d-4)" fill-opacity="0.22" />
      <path d={linePath(layers.l4)} fill="none" stroke="var(--d-1)" stroke-width="1.5" />

      {#each points as p, i}
        {#if (p.limits ?? 0) > 0}
          <polygon
            points="{xAt(i)},{yAt(layers.l4[i]) - 11} {xAt(i) - 4},{yAt(layers.l4[i]) - 4} {xAt(i) + 4},{yAt(layers.l4[i]) - 4}"
            fill="var(--warn)"
          />
        {/if}
        {#if (p.errors ?? 0) > 0}
          <circle
            cx={xAt(i)}
            cy={yAt(layers.l4[i]) - 6}
            r="3"
            fill="var(--bad)"
          />
        {/if}
      {/each}

      {#if hoverIdx !== null}
        <line
          x1={xAt(hoverIdx)}
          y1={padT}
          x2={xAt(hoverIdx)}
          y2={padT + plotH}
          stroke="var(--ink-3)"
          stroke-width="1"
          stroke-dasharray="2 3"
        />
        <circle
          cx={xAt(hoverIdx)}
          cy={yAt(layers.l4[hoverIdx])}
          r="3.5"
          fill="var(--d-1)"
          stroke="var(--bg)"
          stroke-width="1.5"
        />
      {/if}
    {/if}

    {#each xTicks as tick}
      <text x={tick.x} y={height - 6} text-anchor="middle" class="axis-label">
        {tick.label}
      </text>
    {/each}
  </svg>

  {#if hovered}
    <div
      class="chart-tooltip"
      style="left: {hoverPct > 70 ? 'auto' : `min(calc(${hoverPct}% + 12px), calc(100% - 210px))`}; right: {hoverPct > 70 ? `calc(${100 - hoverPct}% + 12px)` : 'auto'};"
    >
      <div class="tt-head">
        {multiDay ? shortDate(hovered.start) : `${shortTime(hovered.start)} – ${shortTime(hovered.end)}`}
        {#if hovered.requests !== undefined}
          <span class="tt-sub">{compact(hovered.requests)} req</span>
        {/if}
      </div>
      <div class="tt-row"><i style="background: var(--d-1)"></i><span>Cache read</span><b>{compact(hovered.cache_read)}</b></div>
      <div class="tt-row"><i style="background: var(--d-2)"></i><span>Uncached in</span><b>{compact(hovered.uncached)}</b></div>
      <div class="tt-row"><i style="background: var(--d-3)"></i><span>Cache write</span><b>{compact(hovered.cache_write)}</b></div>
      <div class="tt-row"><i style="background: var(--d-4)"></i><span>Output</span><b>{compact(hovered.output)}</b></div>
      {#if (hovered.limits ?? 0) > 0 || (hovered.errors ?? 0) > 0}
        <div class="tt-foot">
          {#if (hovered.limits ?? 0) > 0}
            <span class="tone-warn">{hovered.limits} limit</span>
          {/if}
          {#if (hovered.errors ?? 0) > 0}
            <span class="tone-bad">{hovered.errors} error</span>
          {/if}
        </div>
      {/if}
    </div>
  {/if}
</div>

<div class="chart-legend">
  <span class="legend-item"><i style="background: var(--d-1)"></i>Cache read</span>
  <span class="legend-item"><i style="background: var(--d-2)"></i>Uncached input</span>
  <span class="legend-item"><i style="background: var(--d-3)"></i>Cache write</span>
  <span class="legend-item"><i style="background: var(--d-4)"></i>Output</span>
  <span class="legend-item"><i class="tri" style="border-bottom-color: var(--warn)"></i>Limit hit</span>
  <span class="legend-item"><i class="dot" style="background: var(--bad)"></i>Error</span>
</div>
