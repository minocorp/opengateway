import { type ReactNode, useRef, useState } from "react";

import { cn } from "@/lib/utils";

import { VIEW_WIDTH } from "./scale";

export function ChartFrame({
  height,
  label,
  xLabels,
  yLabels,
  slots,
  tip,
  children,
  grid,
}: {
  height: number;
  label: string;
  xLabels: string[];
  yLabels?: string[];
  slots?: number;
  tip?: (index: number) => ReactNode;
  children: ReactNode;
  grid?: number[];
}) {
  const box = useRef<HTMLDivElement>(null);
  const [hover, setHover] = useState<number | null>(null);
  const track = (clientX: number) => {
    const rect = box.current?.getBoundingClientRect();
    if (!rect || !slots) return;
    const ratio = Math.min(0.9999, Math.max(0, (clientX - rect.left) / rect.width));
    setHover(Math.floor(ratio * slots));
  };
  const hoverLeft = hover === null || !slots ? 0 : ((hover + 0.5) / slots) * 100;
  const steps = Math.max(1, (yLabels?.length ?? 0) - 1);
  const lines = grid ?? (yLabels ? yLabels.slice(0, -1).map((_, index) => index / steps) : [0.5]);
  return (
    <div className="flex gap-2.5">
      {yLabels ? (
        <div className="relative hidden w-[34px] shrink-0 text-[11px] leading-none text-muted-foreground tabular-nums md:block" style={{ height }}>
          {yLabels.map((text, index) => (
            <span key={index} className="absolute right-0 -translate-y-1/2" style={{ top: `${(index / steps) * 100}%` }}>
              {text}
            </span>
          ))}
        </div>
      ) : null}
      <div className="flex min-w-0 flex-1 flex-col gap-1.5">
        <div
          ref={box}
          className="relative"
          onPointerMove={(event) => track(event.clientX)}
          onPointerLeave={() => setHover(null)}
        >
          <svg
            viewBox={`0 0 ${VIEW_WIDTH} ${height}`}
            preserveAspectRatio="none"
            role="img"
            aria-label={label}
            className="block w-full"
            style={{ height }}
          >
            {lines.map((at) => (
              <path
                key={at}
                d={`M0 ${Math.max(0.5, height * at).toFixed(1)}H${VIEW_WIDTH}`}
                className="stroke-grid"
                vectorEffect="non-scaling-stroke"
              />
            ))}
            {children}
            <path d={`M0 ${height - 0.5}H${VIEW_WIDTH}`} className="stroke-border" vectorEffect="non-scaling-stroke" />
          </svg>
          {hover !== null && tip ? (
            <>
              <span
                aria-hidden
                className="pointer-events-none absolute inset-y-0 w-px bg-foreground/20"
                style={{ left: `${hoverLeft}%` }}
              />
              <div
                className={cn(
                  "pointer-events-none absolute top-0 z-10 min-w-36 rounded-lg border bg-popover px-2.5 py-2 text-xs shadow-lg",
                  hoverLeft > 60 ? "-translate-x-[calc(100%+10px)]" : "translate-x-2.5",
                )}
                style={{ left: `${hoverLeft}%` }}
              >
                {tip(hover)}
              </div>
            </>
          ) : null}
        </div>
        <div className="flex justify-between text-[11px] text-muted-foreground tabular-nums">
          {xLabels.map((text, index) => (
            <span key={index}>{text}</span>
          ))}
        </div>
      </div>
    </div>
  );
}

export function TipTitle({ children }: { children: ReactNode }) {
  return <div className="mb-1.5 font-medium">{children}</div>;
}

export function TipRow({ color, label, value }: { color: string; label: string; value: string }) {
  return (
    <div className="flex items-center gap-2 py-px">
      <span className="size-2 shrink-0 rounded-[2px]" style={{ background: color }} />
      <span className="truncate text-subtle-foreground">{label}</span>
      <span className="ml-auto pl-3 font-medium tabular-nums">{value}</span>
    </div>
  );
}

export function Legend({ items, columns }: { items: { color: string; label: string }[]; columns?: boolean }) {
  return (
    <div
      className={cn(
        "text-xs text-subtle-foreground",
        columns ? "grid grid-cols-2 gap-x-3 gap-y-1.5 md:flex md:flex-wrap md:gap-x-4" : "flex flex-wrap gap-x-4 gap-y-1.5",
      )}
    >
      {items.map((item) => (
        <span key={item.label} className="flex min-w-0 items-center gap-1.5">
          <span className="size-2 shrink-0 rounded-[2px]" style={{ background: item.color }} />
          <span className="truncate">{item.label}</span>
        </span>
      ))}
    </div>
  );
}
