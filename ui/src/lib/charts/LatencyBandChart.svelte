<script lang="ts">
  import type { TrafficBucket } from "../types";
  import { duration, shortDate, shortTime } from "../format";

  interface Props {
    buckets: TrafficBucket[];
    height?: number;
    multiDay?: boolean;
  }

  let { buckets, height = 190, multiDay = false }: Props = $props();

  const W = 940;
  const padL = 52;
  const padR = 14;
  const padT = 14;
  const padB = 26;
  const plotW = W - padL - padR;
  const plotH = $derived(height - padT - padB);

  let hoverIdx = $state<number | null>(null);

  const maxMs = $derived.by(() => {
    let m = 0;
    for (const b of buckets) {
      if (b.p99_ms && b.p99_ms > m) m = b.p99_ms;
      else if (b.p95_ms && b.p95_ms > m) m = b.p95_ms;
      else if (b.p50_ms && b.p50_ms > m) m = b.p50_ms;
    }
    if (m <= 0) return 1000;
    const exp = Math.pow(10, Math.floor(Math.log10(m)));
    const step = m / exp <= 2 ? exp * 0.5 : m / exp <= 5 ? exp : exp * 2;
    return Math.ceil(m / step) * step;
  });

  function xAt(i: number): number {
    if (buckets.length <= 1) return padL + plotW / 2;
    return padL + (i / (buckets.length - 1)) * plotW;
  }

  function yAt(ms: number): number {
    return padT + plotH - (ms / maxMs) * plotH;
  }

  function bandSegments(lowKey: "p25_ms" | "p50_ms", highKey: "p95_ms" | "p99_ms"): string[] {
    const segs: string[] = [];
    let current: number[] = [];
    const flush = () => {
      if (current.length < 2) {
        current = [];
        return;
      }
      let d = "";
      for (let k = 0; k < current.length; k++) {
        const i = current[k];
        const hi = buckets[i][highKey] ?? buckets[i].p50_ms ?? 0;
        d += `${k === 0 ? "M" : "L"}${xAt(i).toFixed(1)} ${yAt(hi).toFixed(1)} `;
      }
      for (let k = current.length - 1; k >= 0; k--) {
        const i = current[k];
        const lo = buckets[i][lowKey] ?? buckets[i].p50_ms ?? 0;
        d += `L${xAt(i).toFixed(1)} ${yAt(lo).toFixed(1)} `;
      }
      segs.push(`${d}Z`);
      current = [];
    };

    for (let i = 0; i < buckets.length; i++) {
      if (buckets[i].p50_ms !== null) {
        current.push(i);
      } else {
        flush();
      }
    }
    flush();
    return segs;
  }

  const p50Path = $derived.by(() => {
    let d = "";
    let open = false;
    for (let i = 0; i < buckets.length; i++) {
      const v = buckets[i].p50_ms;
      if (v === null) {
        open = false;
        continue;
      }
      d += `${open ? "L" : "M"}${xAt(i).toFixed(1)} ${yAt(v).toFixed(1)} `;
      open = true;
    }
    return d;
  });

  const outerBands = $derived(bandSegments("p25_ms", "p99_ms"));
  const innerBands = $derived(bandSegments("p50_ms", "p95_ms"));

  const yTicks = $derived([0, 0.25, 0.5, 0.75, 1].map((t) => maxMs * t));

  const xTicks = $derived.by(() => {
    if (buckets.length === 0) return [] as { x: number; label: string }[];
    const count = Math.min(6, buckets.length);
    const step = Math.max(1, Math.floor((buckets.length - 1) / Math.max(1, count - 1)));
    const out: { x: number; label: string }[] = [];
    for (let i = 0; i < buckets.length; i += step) {
      const b = buckets[i];
      out.push({
        x: xAt(i),
        label: multiDay ? shortDate(b.start) : shortTime(b.start),
      });
    }
    return out;
  });

  function onPointerMove(e: PointerEvent) {
    if (buckets.length === 0) return;
    const svg = e.currentTarget as SVGSVGElement;
    const rect = svg.getBoundingClientRect();
    const relX = ((e.clientX - rect.left) / rect.width) * W;
    const clamped = Math.max(padL, Math.min(padL + plotW, relX));
    const idx =
      buckets.length === 1
        ? 0
        : Math.round(((clamped - padL) / plotW) * (buckets.length - 1));
    hoverIdx = Math.max(0, Math.min(buckets.length - 1, idx));
  }

  const hovered = $derived(hoverIdx !== null ? buckets[hoverIdx] : null);
  const hoverPct = $derived(hoverIdx !== null ? (xAt(hoverIdx) / W) * 100 : 0);
</script>

<div class="chart-wrap">
  <svg
    class="chart-svg"
    viewBox="0 0 {W} {height}"
    preserveAspectRatio="none"
    style="height: {height}px"
    role="img"
    aria-label="Latency percentiles over time"
    onpointermove={onPointerMove}
    onpointerleave={() => (hoverIdx = null)}
  >
    {#each yTicks as val}
      {@const y = yAt(val)}
      <line x1={padL} y1={y} x2={W - padR} y2={y} class="grid-line" />
      <text x={padL - 8} y={y + 3.5} text-anchor="end" class="axis-label">
        {val === 0 ? "0" : duration(val)}
      </text>
    {/each}

    {#each outerBands as d}
      <path {d} fill="var(--d-1)" fill-opacity="0.07" />
    {/each}
    {#each innerBands as d}
      <path {d} fill="var(--d-1)" fill-opacity="0.16" />
    {/each}

    {#if p50Path}
      <path d={p50Path} fill="none" stroke="var(--d-1)" stroke-width="1.6" />
    {/if}

    {#each buckets as b, i}
      {#if b.p50_ms !== null && (i === 0 || buckets[i - 1].p50_ms === null) && (i === buckets.length - 1 || buckets[i + 1].p50_ms === null)}
        <circle cx={xAt(i)} cy={yAt(b.p50_ms)} r="3" fill="var(--d-1)" />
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
      {#if hovered?.p50_ms !== null && hovered?.p50_ms !== undefined}
        <circle
          cx={xAt(hoverIdx)}
          cy={yAt(hovered.p50_ms)}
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
      style="left: {hoverPct > 70 ? 'auto' : `min(calc(${hoverPct}% + 12px), calc(100% - 190px))`}; right: {hoverPct > 70 ? `calc(${100 - hoverPct}% + 12px)` : 'auto'};"
    >
      <div class="tt-head">
        {multiDay ? shortDate(hovered.start) : `${shortTime(hovered.start)} – ${shortTime(hovered.end)}`}
      </div>
      <div class="tt-row"><i style="background: var(--d-1)"></i><span>p50</span><b>{duration(hovered.p50_ms)}</b></div>
      <div class="tt-row"><i style="background: var(--d-1); opacity: 0.45"></i><span>p95</span><b>{duration(hovered.p95_ms)}</b></div>
      <div class="tt-row"><i style="background: var(--d-1); opacity: 0.25"></i><span>p99</span><b>{duration(hovered.p99_ms)}</b></div>
      <div class="tt-row"><i style="background: var(--ink-4)"></i><span>p25</span><b>{duration(hovered.p25_ms)}</b></div>
    </div>
  {/if}
</div>

<div class="chart-legend">
  <span class="legend-item"><i style="background: var(--d-1)"></i>p50 median</span>
  <span class="legend-item"><i style="background: var(--d-1); opacity: 0.35"></i>p50 – p95 band</span>
  <span class="legend-item"><i style="background: var(--d-1); opacity: 0.14"></i>p25 – p99 range</span>
</div>
