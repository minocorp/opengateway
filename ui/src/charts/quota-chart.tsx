import { useId } from "react";

import type { QuotaLine } from "@/api/types";
import { percent } from "@/lib/format";

import { ChartFrame, TipRow, TipTitle } from "./frame";
import { areaPaths, linear, linePath, VIEW_WIDTH } from "./scale";

export function windowColors(count: number): string[] {
  if (count <= 1) return ["var(--window-2)"];
  if (count === 2) return ["var(--window-1)", "var(--window-2)"];
  return Array.from({ length: count }, (_, index) =>
    index === 0 ? "var(--window-1)" : index === count - 1 ? "var(--window-2)" : "var(--window-3)",
  );
}

export function QuotaChart({
  lines,
  from,
  to,
  height,
  xLabels,
  when,
}: {
  lines: QuotaLine[];
  from: number;
  to: number;
  height: number;
  xLabels: string[];
  when: (ts: number) => string;
}) {
  const colors = windowColors(lines.length);
  const id = `quota${useId().replace(/[^a-zA-Z0-9]/g, "")}`;
  const x = linear([from, to], [0, VIEW_WIDTH]);
  const y = (left: number) => 2 + (1 - left) * (height - 4);
  const first = lines[0];
  const slots = first ? first.points.length : 0;
  return (
    <ChartFrame
      height={height}
      label="Remaining quota"
      xLabels={xLabels}
      slots={slots}
      grid={[0.005, 0.5]}
      tip={(index) => {
        const at = first?.points[index]?.[0];
        return (
          <>
            {at !== undefined ? <TipTitle>{when(at)}</TipTitle> : null}
            {lines.map((line, i) => (
              <TipRow key={line.key} color={colors[i] ?? ""} label={line.label} value={percent(line.points[index]?.[1] ?? null)} />
            ))}
          </>
        );
      }}
    >
      <defs>
        {lines.map((line, index) => (
          <linearGradient key={line.key} id={`${id}-${index}`} x1="0" x2="0" y1="0" y2="1">
            <stop offset="0" stopColor={colors[index]} stopOpacity={0.22} />
            <stop offset="1" stopColor={colors[index]} stopOpacity={0} />
          </linearGradient>
        ))}
      </defs>
      {lines
        .map((line, index) => ({ line, index, color: colors[index] ?? "" }))
        .reverse()
        .map(({ line, index, color }) => (
          <g key={line.key}>
            <path d={areaPaths(line.points, x, y, height)} fill={`url(#${id}-${index})`} />
            <path
              d={linePath(line.points, x, y)}
              fill="none"
              stroke={color}
              strokeWidth={1.6}
              strokeLinejoin="round"
              vectorEffect="non-scaling-stroke"
            />
          </g>
        ))}
    </ChartFrame>
  );
}
