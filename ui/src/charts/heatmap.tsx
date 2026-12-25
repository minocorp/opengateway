const DAYS = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

export function Heatmap({ grid }: { grid: number[][] }) {
  const max = Math.max(1, ...grid.flat());
  return (
    <div className="flex flex-1 flex-col gap-[3px]">
      {grid.map((row, day) => (
        <div key={day} className="flex min-h-3.5 flex-1 gap-0.5 md:min-h-[18px] md:gap-[3px]">
          <span className="flex w-[30px] shrink-0 items-center text-[11px] text-muted-foreground">{DAYS[day]}</span>
          {row.map((value, hour) => (
            <span
              key={hour}
              title={`${DAYS[day]} ${String(hour).padStart(2, "0")}:00 · ${value.toLocaleString("en-US")}`}
              className="min-w-0 flex-1 rounded-[3px] bg-[var(--series-1)]"
              style={{ opacity: value ? 0.12 + (value / max) * 0.88 : 0.06 }}
            />
          ))}
        </div>
      ))}
      <div className="mt-1.5 flex justify-between pl-[33px] text-[11px] text-muted-foreground tabular-nums">
        <span>00</span>
        <span>06</span>
        <span>12</span>
        <span>18</span>
        <span>23</span>
      </div>
    </div>
  );
}
