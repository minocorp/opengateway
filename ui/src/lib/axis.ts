import { clock, day } from "./format";

export function timeLabels(from: number, to: number, count: number, now: number): string[] {
  const short = to - from <= 2 * 86_400;
  return Array.from({ length: count }, (_, index) => {
    const at = from + ((to - from) * index) / (count - 1);
    if (index === count - 1 && Math.abs(to - now) < 3600) return "Now";
    return short ? clock(at) : day(at);
  });
}
