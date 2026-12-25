import type { SessionTurn } from "@/api/types";

export function Timeline({ turns, color }: { turns: SessionTurn[]; color: (turn: SessionTurn) => string }) {
  const first = turns[0];
  const last = turns[turns.length - 1];
  if (!first || !last) return null;
  const start = first.ts;
  const end = Math.max(last.ts + last.duration_ms / 1000, start + 1);
  const span = end - start;
  return (
    <div className="flex flex-col gap-1 py-1">
      {turns.map((turn) => (
        <div key={turn.id} className="relative h-2.5">
          <span
            className="absolute inset-y-0 min-w-1 rounded-[3px]"
            title={`${turn.account ?? "—"} · ${turn.status}`}
            style={{
              left: `${((turn.ts - start) / span) * 100}%`,
              width: `${((turn.duration_ms / 1000) / span) * 100}%`,
              background: color(turn),
            }}
          />
        </div>
      ))}
    </div>
  );
}
