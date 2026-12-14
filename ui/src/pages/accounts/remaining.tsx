import type { WindowSnapshot } from "@/api/types";
import { windowColors } from "@/charts/quota-chart";

export function shortWindow(label: string): string {
  const match = /^(\d+)\s+(hours?|days?|minutes?|months?)\b(.*)$/.exec(label);
  if (!match) return label;
  const unit = { hour: "h", hours: "h", day: "d", days: "d", minute: "m", minutes: "m", month: "mo", months: "mo" }[match[2] ?? ""] ?? "";
  return `${match[1]}${unit}${match[3] ?? ""}`;
}

export function Remaining({ windows, stale }: { windows: WindowSnapshot[]; stale?: boolean }) {
  const live = windows.filter((window) => window.used !== null || window.passed);
  if (stale || !live.length) return <span className="text-muted-foreground">—</span>;
  const colors = windowColors(windows.length);
  return (
    <div className="flex min-w-[200px] flex-col gap-[5px]">
      {windows.map((window, index) => {
        const left = window.passed ? 1 : window.used === null ? null : Math.max(0, Math.min(1, 1 - window.used));
        return (
          <div key={window.key} className="grid grid-cols-[52px_minmax(0,1fr)_36px] items-center gap-2">
            <span className="truncate text-xs text-muted-foreground" title={window.label}>
              {shortWindow(window.label)}
            </span>
            <span className="relative block h-1.5 overflow-hidden rounded-full bg-muted">
              {left !== null ? (
                <span className="absolute inset-y-0 left-0 rounded-full" style={{ width: `${left * 100}%`, background: colors[index] }} />
              ) : null}
            </span>
            <span className="text-right text-xs font-medium">{left === null ? "—" : `${Math.round(left * 100)}%`}</span>
          </div>
        );
      })}
    </div>
  );
}
