import type { ReactNode } from "react";

import { ChartFrame } from "./frame";
import { linear, niceMax, VIEW_WIDTH } from "./scale";

export interface Layer {
  key: string;
  color: string;
  values: number[];
}

export function StackedArea({
  layers,
  height,
  label,
  xLabels,
  format,
  tip,
}: {
  layers: Layer[];
  height: number;
  label: string;
  xLabels: string[];
  format: (value: number) => string;
  tip: (index: number) => ReactNode;
}) {
  const count = layers[0]?.values.length ?? 0;
  const totals = Array.from({ length: count }, (_, i) => layers.reduce((sum, layer) => sum + (layer.values[i] ?? 0), 0));
  const max = niceMax(Math.max(0, ...totals));
  const x = linear([0, Math.max(1, count - 1)], [0, VIEW_WIDTH]);
  const y = linear([0, max], [height, 0]);
  let lower = new Array<number>(count).fill(0);
  const paths = layers.map((layer) => {
    const upper = lower.map((base, i) => base + (layer.values[i] ?? 0));
    const top = upper.map((value, i) => `${i ? "L" : "M"}${x(i).toFixed(1)} ${y(value).toFixed(1)}`).join("");
    const bottom = lower
      .map((value, i) => [i, value] as const)
      .reverse()
      .map(([i, value]) => `L${x(i).toFixed(1)} ${y(value).toFixed(1)}`)
      .join("");
    lower = upper;
    return { key: layer.key, color: layer.color, d: `${top}${bottom}Z` };
  });
  return (
    <ChartFrame
      height={height}
      label={label}
      xLabels={xLabels}
      yLabels={[format(max), format(max / 2), "0"]}
      slots={count}
      tip={tip}
    >
      {count > 1 ? paths.map((path) => <path key={path.key} d={path.d} fill={path.color} />) : null}
    </ChartFrame>
  );
}
