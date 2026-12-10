<script lang="ts">
  import type { AccountBurn } from "../types";
  import { shortDate, shortTime } from "../format";

  interface Props {
    burn: AccountBurn;
    height?: number;
  }

  let { burn, height = 132 }: Props = $props();

  const W = 440;
  const padL = 34;
  const padR = 12;
  const padT = 12;
  const padB = 22;
  const plotW = W - padL - padR;
  const plotH = $derived(height - padT - padB);

  const COLORS = ["var(--d-1)", "var(--d-4)", "var(--d-3)", "var(--d-5)"];

  let hoverTs = $state<number | null>(null);

  const span = $derived(Math.max(1, burn.to - burn.from));
  const multiDay = $derived(span > 36 * 3600);

  function xAt(ts: number): number {
    return padL + ((ts - burn.from) / span) * plotW;
  }

  function yAt(ratio: number): number {
    const c = Math.max(0, Math.min(1, ratio));
    return padT + plotH - c * plotH;
  }

  function stepPath(points: [number, number | null][], until: number): string {
    let d = "";
    let prev: [number, number] | null = null;
    let lastTs = -Infinity;
    for (const [ts, val] of points) {
      if (val === null) {
        prev = null;
        continue;
      }
      const x = xAt(ts);
      const y = yAt(val);
      if (prev === null) {
        d += `M${x.toFixed(1)} ${y.toFixed(1)} `;
      } else {
        d += `L${x.toFixed(1)} ${prev[1].toFixed(1)} L${x.toFixed(1)} ${y.toFixed(1)} `;
      }
      prev = [x, y];
      lastTs = ts;
    }
    if (prev !== null && until > lastTs) {
      d += `L${xAt(until).toFixed(1)} ${prev[1].toFixed(1)} `;
    }
    return d;
  }

  function onPointerMove(e: PointerEvent) {
    const svg = e.currentTarget as SVGSVGElement;
    const rect = svg.getBoundingClientRect();
    const relX = ((e.clientX - rect.left) / rect.width) * W;
    const clamped = Math.max(padL, Math.min(padL + plotW, relX));
    hoverTs = Math.round(burn.from + ((clamped - padL) / plotW) * span);
  }

  const hoverInfo = $derived.by(() => {
    if (hoverTs === null) return null;
    const ts = hoverTs;
    const vals: { label: string; value: number | null; color: string }[] = [];
    burn.series.forEach((s, idx) => {
      let chosen: number | null = null;
      if (ts <= s.until) {
        for (const [ptTs, v] of s.points) {
          if (ptTs <= ts) {
            chosen = v;
          } else {
            break;
          }
        }
      }
      vals.push({
        label: s.label,
        value: chosen,
        color: COLORS[idx % COLORS.length],
      });
    });
    return { ts, vals };
  });

  const hasPoints = $derived(
    burn.series.some((s) => s.points.some(([, value]) => value !== null)),
  );

  function lastPoint(points: [number, number | null][]): [number, number] | null {
    for (let i = points.length - 1; i >= 0; i -= 1) {
      const [ts, val] = points[i];
      if (val !== null) return [ts, val];
    }
    return null;
  }

  const hoverPct = $derived(hoverTs !== null ? (xAt(hoverTs) / W) * 100 : 0);
</script>

<div class="chart-wrap">
  <svg
    class="chart-svg"
    viewBox="0 0 {W} {height}"
    preserveAspectRatio="none"
    style="height: {height}px"
    role="img"
    aria-label="Quota burn for {burn.name}"
    onpointermove={onPointerMove}
    onpointerleave={() => (hoverTs = null)}
  >
    {#each [0, 0.5, 1] as ratio}
      {@const y = yAt(ratio)}
      <line x1={padL} y1={y} x2={W - padR} y2={y} class="grid-line" />
      <text x={padL - 6} y={y + 3} text-anchor="end" class="axis-label">{Math.round(ratio * 100)}%</text>
    {/each}

    {#each burn.resets as rTs}
      {#if rTs >= burn.from && rTs <= burn.to}
        <line
          x1={xAt(rTs)}
          y1={padT}
          x2={xAt(rTs)}
          y2={padT + plotH}
          stroke="var(--border-strong)"
          stroke-width="1"
          stroke-dasharray="2 3"
        />
      {/if}
    {/each}

    {#each burn.series as s, idx}
      {@const d = stepPath(s.points, s.until)}
      {@const last = lastPoint(s.points)}
      {#if d}
        <path
          {d}
          fill="none"
          stroke={COLORS[idx % COLORS.length]}
          stroke-width="1.6"
        />
      {/if}
      {#if last}
        <circle
          cx={xAt(Math.max(last[0], s.until))}
          cy={yAt(last[1])}
          r="2.6"
          fill={COLORS[idx % COLORS.length]}
        />
      {/if}
      {#if s.projection}
        <line
          x1={xAt(s.projection.x0)}
          y1={yAt(s.projection.y0)}
          x2={xAt(s.projection.x1)}
          y2={yAt(s.projection.y1)}
          stroke={COLORS[idx % COLORS.length]}
          stroke-width="1.4"
          stroke-dasharray="4 3"
          stroke-opacity="0.75"
        />
      {/if}
    {/each}

    {#if !hasPoints}
      <text x={padL + plotW / 2} y={padT + plotH / 2 + 4} text-anchor="middle" class="axis-label">
        No readings yet
      </text>
    {/if}

    {#each burn.marks as mark}
      {#if mark.at >= burn.from && mark.at <= burn.to}
        {@const mx = xAt(mark.at)}
        <polygon
          points="{mx},{padT + 2} {mx - 4},{padT + 9} {mx + 4},{padT + 9}"
          fill="var(--warn)"
        />
      {/if}
    {/each}

    {#if hoverTs !== null}
      <line
        x1={xAt(hoverTs)}
        y1={padT}
        x2={xAt(hoverTs)}
        y2={padT + plotH}
        stroke="var(--ink-3)"
        stroke-width="1"
        stroke-dasharray="2 2"
      />
    {/if}

    <text x={padL} y={height - 5} text-anchor="start" class="axis-label">
      {multiDay ? shortDate(burn.from) : shortTime(burn.from)}
    </text>
    <text x={W - padR} y={height - 5} text-anchor="end" class="axis-label">
      {multiDay ? shortDate(burn.to) : shortTime(burn.to)}
    </text>
  </svg>

  {#if hoverInfo}
    <div
      class="chart-tooltip"
      style="left: {hoverPct > 60 ? 'auto' : `min(calc(${hoverPct}% + 10px), calc(100% - 170px))`}; right: {hoverPct > 60 ? `calc(${100 - hoverPct}% + 10px)` : 'auto'};"
    >
      <div class="tt-head">
        {multiDay ? `${shortDate(hoverInfo.ts)} ${shortTime(hoverInfo.ts)}` : shortTime(hoverInfo.ts)}
      </div>
      {#each hoverInfo.vals as v}
        <div class="tt-row">
          <i style="background: {v.color}"></i>
          <span>{v.label}</span>
          <b>{v.value !== null ? `${Math.round(v.value * 100)}%` : "—"}</b>
        </div>
      {/each}
    </div>
  {/if}
</div>
