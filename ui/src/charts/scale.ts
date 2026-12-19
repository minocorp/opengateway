export const VIEW_WIDTH = 1000;

export function niceMax(value: number): number {
  const half = Math.max(1, value / 2);
  const exponent = 10 ** Math.floor(Math.log10(half));
  const steps = exponent < 10 ? [1, 2, 3, 4, 5, 6, 8, 10] : [1, 1.5, 2, 2.5, 3, 4, 5, 6, 8, 10];
  const step = steps.find((candidate) => candidate * exponent >= half) ?? 10;
  return 2 * step * exponent;
}

export function linear(domain: [number, number], range: [number, number]) {
  const [d0, d1] = domain;
  const [r0, r1] = range;
  const span = d1 - d0 || 1;
  return (value: number) => r0 + ((value - d0) / span) * (r1 - r0);
}

export function linePath(points: [number, number | null][], x: (v: number) => number, y: (v: number) => number): string {
  let path = "";
  let pen = false;
  for (const [px, py] of points) {
    if (py === null) {
      pen = false;
      continue;
    }
    path += `${pen ? "L" : "M"}${x(px).toFixed(1)} ${y(py).toFixed(1)}`;
    pen = true;
  }
  return path;
}

export function areaPaths(
  points: [number, number | null][],
  x: (v: number) => number,
  y: (v: number) => number,
  base: number,
): string {
  const runs: [number, number][][] = [];
  let run: [number, number][] = [];
  for (const [px, py] of points) {
    if (py === null) {
      if (run.length) runs.push(run);
      run = [];
    } else {
      run.push([px, py]);
    }
  }
  if (run.length) runs.push(run);
  return runs
    .map((segment) => {
      const first = segment[0];
      const last = segment[segment.length - 1];
      if (!first || !last) return "";
      const top = segment.map(([px, py], index) => `${index ? "L" : "M"}${x(px).toFixed(1)} ${y(py).toFixed(1)}`).join("");
      return `${top}L${x(last[0]).toFixed(1)} ${base}L${x(first[0]).toFixed(1)} ${base}Z`;
    })
    .join("");
}

export function ticks(from: number, to: number, count: number): number[] {
  if (count < 2) return [from];
  return Array.from({ length: count }, (_, index) => from + ((to - from) * index) / (count - 1));
}
