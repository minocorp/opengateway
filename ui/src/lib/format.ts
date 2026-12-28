const DAY = 86_400;

export function count(value: number): string {
  return Math.round(value).toLocaleString("en-US");
}

export function compact(value: number): string {
  const abs = Math.abs(value);
  const units: [number, string][] = [
    [1e9, "B"],
    [1e6, "M"],
    [1e3, "k"],
  ];
  for (const [size, unit] of units) {
    if (abs >= size) {
      const scaled = value / size;
      return `${scaled >= 100 ? Math.round(scaled) : scaled.toFixed(1)}${unit}`;
    }
  }
  return String(Math.round(value));
}

export function percent(ratio: number | null | undefined, digits = 0): string {
  if (ratio === null || ratio === undefined) return "—";
  return `${(Math.max(0, Math.min(1, ratio)) * 100).toFixed(digits)}%`;
}

export function seconds(ms: number | null | undefined): string {
  if (ms === null || ms === undefined) return "—";
  if (ms < 1000) return `${Math.round(ms)}ms`;
  if (ms < 60_000) return `${(ms / 1000).toFixed(2)}s`;
  const m = Math.floor(ms / 60_000);
  return `${m}m ${String(Math.floor((ms % 60_000) / 1000)).padStart(2, "0")}s`;
}

export function axisSeconds(ms: number): string {
  if (ms === 0) return "0";
  if (ms < 1000) return `${Math.round(ms)}ms`;
  return `${Number((ms / 1000).toFixed(1))}s`;
}

export function span(secs: number): string {
  if (secs < 60) return `${Math.max(0, Math.round(secs))}s`;
  const m = Math.floor(secs / 60);
  if (m < 60) return `${m}m`;
  const h = Math.floor(m / 60);
  if (h < 24) return m % 60 ? `${h}h ${m % 60}m` : `${h}h`;
  const d = Math.floor(h / 24);
  return h % 24 ? `${d}d ${h % 24}h` : `${d}d`;
}

export function ago(ts: number, now: number): string {
  const diff = Math.max(0, now - ts);
  if (diff < 60) return "Just now";
  if (diff < 3600) return `${Math.floor(diff / 60)}m ago`;
  if (diff < DAY) return `${Math.floor(diff / 3600)}h ago`;
  if (diff < 2 * DAY) return "Yesterday";
  return `${Math.floor(diff / DAY)}d ago`;
}

const clockFormat = new Intl.DateTimeFormat("en-GB", { hour: "2-digit", minute: "2-digit", hourCycle: "h23" });
const secondsFormat = new Intl.DateTimeFormat("en-GB", {
  hour: "2-digit",
  minute: "2-digit",
  second: "2-digit",
  hourCycle: "h23",
});
const dayFormat = new Intl.DateTimeFormat("en-US", { month: "short", day: "numeric" });
const weekdayFormat = new Intl.DateTimeFormat("en-US", { weekday: "short" });

export function clock(ts: number): string {
  return clockFormat.format(ts * 1000);
}

export function clockSeconds(ts: number): string {
  return secondsFormat.format(ts * 1000);
}

export function day(ts: number): string {
  return dayFormat.format(ts * 1000);
}

export function dayClock(ts: number): string {
  return `${day(ts)}, ${clock(ts)}`;
}

export function dateTime(ts: number): string {
  return `${day(ts)}, ${clockSeconds(ts)}`;
}

export function logTime(ts: number, now: number): string {
  const sameDay = new Date(ts * 1000).toDateString() === new Date(now * 1000).toDateString();
  return sameDay ? clockSeconds(ts) : `${day(ts)} ${clock(ts)}`;
}

export function resetTime(ts: number, now: number): string {
  const ahead = ts - now;
  if (ahead < DAY && new Date(ts * 1000).getDate() === new Date(now * 1000).getDate()) return clock(ts);
  if (ahead < 7 * DAY) return `${weekdayFormat.format(ts * 1000)} ${clock(ts)}`;
  return day(ts);
}

export function axisTime(ts: number, rangeSecs: number): string {
  return rangeSecs <= DAY ? clock(ts) : day(ts);
}

export function tokens(value: number | null | undefined): string {
  return value === null || value === undefined ? "—" : compact(value);
}

export function usd(value: number | null | undefined): string {
  if (value === null || value === undefined) return "—";
  if (value === 0) return "$0.00";
  if (Math.abs(value) < 0.01) return `$${value.toFixed(4)}`;
  return `$${value.toFixed(2)}`;
}
