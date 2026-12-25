import type { ReactNode } from "react";

import { ChartFrame } from "./frame";
import { linear, linePath, niceMax, VIEW_WIDTH } from "./scale";

export function LineChart({
  series,
  height,
  label,
  xLabels,
  format,
  tip,
}: {
  series: { key: string; color: string; values: (number | null)[] }[];
  height: number;
  label: string;
  xLabels: string[];
  format: (value: number) => string;
  tip: (index: number) => ReactNode;
}) {
  const count = series[0]?.values.length ?? 0;
  const max = niceMax(Math.max(0, ...series.flatMap((line) => line.values.filter((v): v is number => v !== null))));
  const x = linear([0, Math.max(1, count - 1)], [0, VIEW_WIDTH]);
  const y = linear([0, max], [height - 2, 2]);
  return (
    <ChartFrame
      height={height}
      label={label}
      xLabels={xLabels}
      yLabels={[format(max), format(max / 2), "0"]}
      slots={count}
      tip={tip}
    >
      {series.map((line) => (
        <path
          key={line.key}
          d={linePath(
            line.values.map((value, i) => [i, value]),
            x,
            y,
          )}
          fill="none"
          stroke={line.color}
          strokeWidth={1.6}
          strokeLinejoin="round"
          vectorEffect="non-scaling-stroke"
        />
      ))}
    </ChartFrame>
  );
}
