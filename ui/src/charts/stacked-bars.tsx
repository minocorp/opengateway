import type { ReactNode } from "react";

import type { Layer } from "./stacked-area";
import { ChartFrame } from "./frame";
import { niceMax, VIEW_WIDTH } from "./scale";

export function StackedBars({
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
  const band = VIEW_WIDTH / Math.max(1, count);
  const width = band * (count > 40 ? 0.7 : 0.6);
  const rects: { key: string; x: number; y: number; h: number; color: string }[] = [];
  for (let i = 0; i < count; i++) {
    let top = height;
    for (const layer of layers) {
      const h = ((layer.values[i] ?? 0) / max) * height;
      if (h <= 0) continue;
      top -= h;
      rects.push({ key: `${layer.key}-${i}`, x: i * band + (band - width) / 2, y: top, h, color: layer.color });
    }
  }
  return (
    <ChartFrame
      height={height}
      label={label}
      xLabels={xLabels}
      yLabels={[format(max), format(max / 2), "0"]}
      slots={count}
      tip={tip}
      grid={[0.25, 0.5, 0.75]}
    >
      {rects.map((rect) => (
        <rect key={rect.key} x={rect.x} y={rect.y} width={width} height={rect.h} fill={rect.color} />
      ))}
    </ChartFrame>
  );
}
