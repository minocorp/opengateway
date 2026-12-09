<script lang="ts">
  import type { PooledChart } from "../types";
  import { shortDate, shortTime } from "../format";

  interface Props {
    chart: PooledChart;
    now: number;
    height?: number;
  }

  let { chart, now, height = 220 }: Props = $props();

  const W = 940;
  const padL = 44;
  const padR = 16;
  const padT = 16;
  const padB = 26;
  const plotW = W - padL - padR;
  const plotH = $derived(height - padT - padB);

  const PALETTE = [
    "var(--d-1)",
    "var(--d-4)",
    "var(--d-3)",
    "var(--d-5)",
    "var(--d-6)",
    "var(--d-2)",
  ];

  let hoverTs = $state<number | null>(null);

  const span = $derived(Math.max(1, chart.to - chart.from));
  const multiDay = $derived(span > 36 * 3600);
  const maxY = $derived(Math.max(1, chart.max));

  function xAt(ts: number): number {
    return padL + ((ts - chart.from) / span) * plotW;
  }

  function yAt(v: number): number {
    return padT + plotH - (v / maxY) * plotH;
  }

  const accountPalette = $derived.by(() => {
    const map = new Map<string, number>();
    let next = 0;
    for (const b of chart.bands) {
      if (!b.is_other && !map.has(b.account)) {
        map.set(b.account, next++);
      }
    }
    return map;
  });

  function colorFor(account: string, isOther: boolean): string {
    if (isOther) return "var(--d-other)";
    const idx = accountPalette.get(account) ?? 0;
    return PALETTE[idx % PALETTE.length];
  }

  function bandPath(steps: [number, number, number, number][]): string {
    if (steps.length === 0) return "";
    let d = "";
    for (const [x0, x1, y0, y1] of steps) {
      const lx0 = xAt(x0).toFixed(1);
      const lx1 = xAt(x1).toFixed(1);
      const ly0 = yAt(y0).toFixed(1);
      const ly1 = yAt(y1).toFixed(1);
      d += `M${lx0} ${ly0} L${lx0} ${ly1} L${lx1} ${ly1} L${lx1} ${ly0} Z `;
    }
    return d;
  }

  const yTicks = $derived.by(() => {
    const count = Math.min(4, Math.max(1, Math.ceil(maxY)));
    const out: number[] = [];
    for (let i = 0; i <= count; i++) {
      out.push((maxY * i) / count);
    }
    return out;
  });

  const xTicks = $derived.by(() => {
    const out: { x: number; label: string }[] = [];
    const steps = 6;
    for (let i = 0; i <= steps; i++) {
      const ts = Math.round(chart.from + (span * i) / steps);
      out.push({
        x: xAt(ts),
        label: multiDay ? shortDate(ts) : shortTime(ts),
      });
    }
    return out;
  });

  const nowX = $derived(
    now >= chart.from && now <= chart.to ? xAt(now) : null,
  );

  function onPointerMove(e: PointerEvent) {
    const svg = e.currentTarget as SVGSVGElement;
    const rect = svg.getBoundingClientRect();
    const relX = ((e.clientX - rect.left) / rect.width) * W;
    const clamped = Math.max(padL, Math.min(padL + plotW, relX));
    hoverTs = Math.round(chart.from + ((clamped - padL) / plotW) * span);
  }

  const hoverValues = $derived.by(() => {
    if (hoverTs === null) return null;
    const ts = hoverTs;
    const rows: { account: string; value: number; color: string; hatched: boolean }[] = [];
    let total = 0;
    chart.bands.forEach((b) => {
      const hit = b.steps.find(([x0, x1]) => ts >= x0 && ts <= x1);
      if (hit) {
        const val = Math.max(0, hit[3] - hit[2]);
        total += val;
        rows.push({
          account: b.account,
          value: val,
          color: colorFor(b.account, b.is_other),
          hatched: b.hatched,
        });
      }
    });
    return { ts, rows, total };
  });

  const hoverPct = $derived(hoverTs !== null ? (xAt(hoverTs) / W) * 100 : 0);
</script>

<div class="chart-wrap">
  <svg
    class="chart-svg"
    viewBox="0 0 {W} {height}"
    preserveAspectRatio="none"
    style="height: {height}px"
    role="img"
    aria-label="Pooled quota remaining over time"
    onpointermove={onPointerMove}
    onpointerleave={() => (hoverTs = null)}
  >
    <defs>
      {#each chart.bands as b, idx}
        <pattern
          id="hatch-{idx}"
          width="6"
          height="6"
          patternTransform="rotate(45 0 0)"
          patternUnits="userSpaceOnUse"
        >
          <rect width="6" height="6" fill={colorFor(b.account, b.is_other)} fill-opacity="0.10" />
          <line
            x1="0"
            y1="0"
            x2="0"
            y2="6"
            stroke={colorFor(b.account, b.is_other)}
            stroke-opacity="0.55"
            stroke-width="1.5"
          />
        </pattern>
      {/each}
    </defs>

    {#each chart.shades as [s0, s1]}
      <rect
        x={xAt(s0)}
        y={padT}
        width={Math.max(1, xAt(s1) - xAt(s0))}
        height={plotH}
        fill="var(--ink)"
        fill-opacity="0.03"
      />
    {/each}

    {#each yTicks as val}
      {@const y = yAt(val)}
      <line x1={padL} y1={y} x2={W - padR} y2={y} class="grid-line" />
      <text x={padL - 8} y={y + 3.5} text-anchor="end" class="axis-label">
        {val.toFixed(1)}×
      </text>
    {/each}

    {#each chart.bands as b, idx}
      {@const d = bandPath(b.steps)}
      {#if d}
        <path
          {d}
          fill={b.hatched ? `url(#hatch-${idx})` : colorFor(b.account, b.is_other)}
          fill-opacity={b.hatched ? 1 : 0.24}
          stroke={colorFor(b.account, b.is_other)}
          stroke-width="1"
          stroke-opacity="0.7"
        />
      {/if}
    {/each}

    {#if nowX !== null}
      <line
        x1={nowX}
        y1={padT}
        x2={nowX}
        y2={padT + plotH}
        stroke="var(--ink-2)"
        stroke-width="1"
        stroke-dasharray="3 3"
      />
      <text x={nowX - 4} y={padT + 10} text-anchor="end" class="axis-label">Now</text>
    {/if}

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

    {#each xTicks as tick}
      <text x={tick.x} y={height - 6} text-anchor="middle" class="axis-label">
        {tick.label}
      </text>
    {/each}
  </svg>

  {#if hoverValues}
    <div
      class="chart-tooltip"
      style="left: {hoverPct > 70 ? 'auto' : `min(calc(${hoverPct}% + 12px), calc(100% - 210px))`}; right: {hoverPct > 70 ? `calc(${100 - hoverPct}% + 12px)` : 'auto'};"
    >
      <div class="tt-head">
        {multiDay ? `${shortDate(hoverValues.ts)} ${shortTime(hoverValues.ts)}` : shortTime(hoverValues.ts)}
        <span class="tt-sub">{hoverValues.total.toFixed(2)}× left</span>
      </div>
      {#each hoverValues.rows as r}
        <div class="tt-row">
          <i style="background: {r.color}"></i>
          <span>{r.account}{r.hatched ? " (stale)" : ""}</span>
          <b>{Math.round(r.value * 100)}%</b>
        </div>
      {/each}
    </div>
  {/if}
</div>

<div class="chart-legend">
  {#each chart.bands as b}
    <span class="legend-item">
      <i style="background: {colorFor(b.account, b.is_other)}"></i>
      {b.account}{b.hatched ? " (stale)" : ""}
    </span>
  {/each}
</div>
